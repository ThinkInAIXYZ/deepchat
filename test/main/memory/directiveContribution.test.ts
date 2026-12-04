import { describe, expect, it } from 'vitest'

import {
  buildDirectiveContribution,
  DEFAULT_DIRECTIVE_CONTRIBUTION_TOKEN_BUDGET,
  DIRECTIVE_CONTRIBUTION_POLICY_VERSION
} from '@/memory/injection'
import type { AgentMemoryDirectiveRow } from '@/memory/types'

function directive(
  id: string,
  content: string,
  options: Partial<AgentMemoryDirectiveRow> = {}
): AgentMemoryDirectiveRow {
  return {
    agent_id: 'agent-a',
    id,
    kind: 'instruction',
    status: 'active',
    source: 'manual',
    content,
    normalized_topic: null,
    identity_hash: id.padEnd(64, '0').slice(0, 64),
    created_at: 1,
    updated_at: 1,
    ...options
  }
}

describe('directive contribution', () => {
  it('renders only active directives in a distinct trusted container', () => {
    const result = buildDirectiveContribution([
      directive('older', 'Use concise answers.', { updated_at: 10 }),
      directive('newer', 'Prefer TypeScript examples.', {
        source: 'derived_suggestion',
        updated_at: 20
      }),
      directive('draft', 'This suggestion is not approved.', {
        status: 'draft',
        source: 'derived_suggestion',
        updated_at: 30
      })
    ])

    expect(result.content).toMatch(
      /^<runtime-directives policy-version="1">[\s\S]*Prefer TypeScript examples\.[\s\S]*Use concise answers\.[\s\S]*<\/runtime-directives>$/
    )
    expect(result.content).not.toContain('context-data')
    expect(result.content).not.toContain('This suggestion is not approved.')
    expect(result.manifest).toMatchObject({
      policyVersion: DIRECTIVE_CONTRIBUTION_POLICY_VERSION,
      selected: [
        {
          id: 'newer',
          kind: 'instruction',
          source: 'derived_suggestion'
        },
        {
          id: 'older',
          kind: 'instruction',
          source: 'manual'
        }
      ],
      dropped: [],
      tokenBudget: DEFAULT_DIRECTIVE_CONTRIBUTION_TOKEN_BUDGET,
      itemTokenBudget: 192
    })
  })

  it('uses deterministic ID ordering and keeps the newest duplicate snapshot', () => {
    const result = buildDirectiveContribution([
      directive('same', 'Old snapshot', { updated_at: 1 }),
      directive('z-last', 'Z', { updated_at: 3 }),
      directive('a-first', 'A', { updated_at: 3 }),
      directive('same', 'New snapshot', { updated_at: 2 })
    ])

    expect(result.manifest?.selected.map((item) => item.id)).toEqual(['a-first', 'z-last', 'same'])
    expect(result.content).toContain('New snapshot')
    expect(result.content).not.toContain('Old snapshot')
  })

  it('returns no contribution when every directive is untrusted', () => {
    expect(
      buildDirectiveContribution([
        directive('draft', 'Draft', { status: 'draft', source: 'derived_suggestion' }),
        directive('rejected', 'Rejected', {
          status: 'rejected',
          source: 'derived_suggestion'
        })
      ])
    ).toEqual({ content: null, manifest: null })
  })
})
