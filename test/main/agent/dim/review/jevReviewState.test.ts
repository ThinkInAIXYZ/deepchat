import { describe, expect, it } from 'vitest'
import {
  estimateJevTokens,
  fitJevReviewState,
  JEV_REVIEW_MAX_STATE_TOKENS
} from '@/agent/dim/review/jevReviewState'
import type { ToolPermissionReviewRequest } from '@/agent/dim/review/types'

const buildRequest = (
  overrides: Partial<ToolPermissionReviewRequest> = {}
): ToolPermissionReviewRequest => ({
  sessionId: 'session-1',
  messageId: 'message-1',
  toolCallId: 'call-1',
  toolName: 'write',
  toolArgs: '{"path":"src/a.ts"}',
  reason: 'tool_call',
  ...overrides
})

const proposedActionOf = (state: Record<string, unknown>): Record<string, unknown> =>
  state.proposedAction as Record<string, unknown>

describe('estimateJevTokens', () => {
  it('charges JSON punctuation heavily, which is where a characters-per-token ratio undercounts', () => {
    const letters = 'a'.repeat(90)
    const json = '{"a":"b",'.repeat(10)

    expect(estimateJevTokens(json)).toBeGreaterThan(estimateJevTokens(letters) * 2)
  })
})

describe('fitJevReviewState', () => {
  it('leaves a normal action untouched, including the permission payload', () => {
    const fitted = fitJevReviewState({
      request: buildRequest({
        permission: { permissionType: 'write' } as ToolPermissionReviewRequest['permission']
      }),
      recentMessages: [{ role: 'user', content: 'fix the typo in src/a.ts' }]
    })

    expect(fitted?.shape).toBe('full')
    expect(proposedActionOf(fitted!.state).permission).toEqual({ permissionType: 'write' })
    expect(proposedActionOf(fitted!.state).toolArgs).toBe('{"path":"src/a.ts"}')
  })

  it('tightens further when the full shape still exceeds the budget', () => {
    // With every scalar bounded, the `paths` array is the only dimension left that can exceed the
    // budget, so this is what still reaches the tighter shapes. Punctuation-heavy entries because the
    // estimator charges those most — the point is to exercise the fitting, not to claim this is a
    // common shape. Realistically the widest shape fits, and the tighter ones are a safety net.
    const fitted = fitJevReviewState({
      request: buildRequest({
        permission: {
          permissionType: 'write',
          paths: Array.from({ length: 200 }, (_, i) => `${i}${'!'.repeat(2_000)}`)
        } as ToolPermissionReviewRequest['permission']
      }),
      recentMessages: []
    })

    expect(fitted).not.toBeNull()
    expect(fitted!.shape).not.toBe('full')
    expect(typeof proposedActionOf(fitted!.state).permission).toBe('string')
    expect(fitted!.estimatedTokens).toBeLessThanOrEqual(JEV_REVIEW_MAX_STATE_TOKENS)
  })

  it('does not flag re-encoding the permission payload as truncation', () => {
    // In a tighter shape the permission is re-encoded as JSON. That changes its form, not its content,
    // so it must not refuse auto_allow for every action that happens to carry a permission payload.
    const fitted = fitJevReviewState({
      request: buildRequest({
        permission: {
          permissionType: 'command',
          command: 'git status'
        } as ToolPermissionReviewRequest['permission']
      }),
      recentMessages: []
    })

    expect(fitted?.actionTruncated).toBe(false)
  })
})
