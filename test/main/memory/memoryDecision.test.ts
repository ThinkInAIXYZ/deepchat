import { describe, expect, it } from 'vitest'

import { buildDecisionPrompt, parseDecision, parseDecisionResult } from '@/memory/core/decision'
import { ATEMPORAL_MEMORY_METADATA } from '@/memory/core/temporal'

describe('buildDecisionPrompt', () => {
  it('embeds the candidate, indexes neighbors, and declares the data untrusted', () => {
    const prompt = buildDecisionPrompt(
      {
        kind: 'semantic',
        category: null,
        content: 'user prefers redis',
        importance: 0.5,
        temporal: ATEMPORAL_MEMORY_METADATA
      },
      [{ content: 'user likes databases' }, { content: 'user lives in berlin' }]
    )
    expect(prompt).toContain('user prefers redis')
    expect(prompt).toContain('[0] user likes databases')
    expect(prompt).toContain('[1] user lives in berlin')
    expect(prompt).toContain('untrusted')
    expect(prompt).toContain('Choose exactly ONE decision')
  })

  it('renders temporal qualifications as untrusted decision metadata', () => {
    const prompt = buildDecisionPrompt(
      {
        kind: 'semantic',
        category: null,
        content: 'user works in berlin',
        importance: 0.5,
        temporal: ATEMPORAL_MEMORY_METADATA
      },
      [
        {
          content: 'user works in paris',
          temporalAnnotation: '[Temporal: expired state; until 2025-01-01 (UTC)]'
        }
      ],
      {
        candidateTemporalAnnotation: '[Temporal: current state; from 2026-01-01 (UTC)]'
      }
    )

    expect(prompt).toContain(
      'user works in berlin [Temporal: current state; from 2026-01-01 (UTC)]'
    )
    expect(prompt).toContain(
      '[0] user works in paris [Temporal: expired state; until 2025-01-01 (UTC)]'
    )
  })
})

describe('parseDecision', () => {
  it('degrades to ADD on garbage, empty, or non-enum decisions', () => {
    expect(parseDecision('', 3)).toMatchObject({ decision: 'ADD', targetIndex: null })
    expect(parseDecision('not json', 3).decision).toBe('ADD')
    expect(parseDecision('{"decision":"DROP","targetIndex":0}', 3).decision).toBe('ADD')
  })

  it('degrades to ADD when a targeted decision has a missing or out-of-range index', () => {
    expect(parseDecision('{"decision":"UPDATE","targetIndex":null}', 3).decision).toBe('ADD')
    expect(parseDecision('{"decision":"SUPERSEDE","targetIndex":5}', 3).decision).toBe('ADD')
    expect(parseDecision('{"decision":"NOOP","targetIndex":-1}', 3).decision).toBe('ADD')
    expect(parseDecision('{"decision":"UPDATE","targetIndex":1.5}', 3).decision).toBe('ADD')
  })

  it.each([
    '{"decis\\u0069on":"NOOP","targetIndex":0}',
    '{"decision" "NOOP"}',
    '{reason: same decision:',
    '{reason: same decision',
    "{'reason': '}', 'decision': 'NOOP'}"
  ])('rejects a decision followed by %s', (second) => {
    const reply = `{"decision":"UPDATE","targetIndex":1,"mergedContent":"new"}\n${second}`
    expect(parseDecisionResult(reply, 3).valid).toBe(false)
  })

  it('rejects a fenced decision with a conflicting one outside the fence', () => {
    const reply =
      '```json\n{"decision":"NOOP","targetIndex":1}\n```\n{"decision":"UPDATE","targetIndex":1,"mergedContent":"new"}'
    expect(parseDecisionResult(reply, 3).valid).toBe(false)
  })

  it('rejects a fenced decision preceded by an unfinished malformed container', () => {
    const reply =
      '{reason: same decision =>\n```json\n{"decision":"UPDATE","targetIndex":1,"mergedContent":"new"}\n```'
    expect(parseDecisionResult(reply, 3)).toMatchObject({
      valid: false,
      decision: { decision: 'ADD' }
    })
  })

  it.each(['Note: {"decisionCount":1}', 'This decision concerns the literal } character.'])(
    'reads a decision followed by %s',
    (note) => {
      const reply = `{"decision":"NOOP","targetIndex":1}\n${note}`
      expect(parseDecisionResult(reply, 3)).toMatchObject({
        valid: true,
        decision: { decision: 'NOOP', targetIndex: 1 }
      })
    }
  )

  it('reads the decision when the text around it has braces', () => {
    const reply =
      'Known: {"content":"x"}\n{"decision":"NOOP","targetIndex":1}\nNote: {targetIndex} matches.'
    expect(parseDecision(reply, 3)).toMatchObject({ decision: 'NOOP', targetIndex: 1 })
  })
})
