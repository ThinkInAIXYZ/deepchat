import { describe, expect, it } from 'vitest'
import { resolveSemanticNotification } from '@shared/notifications'

describe('semantic notification contract', () => {
  it('uses bounded inferred recovery only for one-shot provider failures', () => {
    const resolved = resolveSemanticNotification({
      code: 'providerDeeplink.failed',
      reason: 'invalid-payload'
    })

    expect(resolved.quietTtlMs).toBe(30_000)
    expect(resolved.routing.waitWhenUnavailable).toBe(false)
  })
})
