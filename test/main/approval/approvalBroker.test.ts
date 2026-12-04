import { afterEach, describe, expect, it, vi } from 'vitest'
import { ApprovalBroker, ApprovalCapacityError, type ApprovalEvent } from '@/approval'

const binding = (argumentsValue: unknown, scopeKey = 'scope-1') => ({
  domain: 'test',
  scopeKey,
  operation: 'resource.update',
  effect: 'write',
  bindingKey: 'resource-1',
  arguments: argumentsValue,
  metadata: { privateValue: 'metadata-secret' }
})

afterEach(() => {
  vi.useRealTimers()
})

describe('ApprovalBroker', () => {
  it('settles timeout and abort without leaving resolvable requests', async () => {
    vi.useFakeTimers()
    const broker = new ApprovalBroker({ defaultTimeoutMs: 50 })
    const timed = broker.create(binding({ value: 1 }))
    const timedDecision = broker.wait(timed.requestId)
    await vi.advanceTimersByTimeAsync(50)
    await expect(timedDecision).resolves.toEqual({ allowed: false, reason: 'timeout' })

    const controller = new AbortController()
    const aborted = broker.create(binding({ value: 2 }))
    const abortedDecision = broker.wait(aborted.requestId, controller.signal)
    controller.abort()
    await expect(abortedDecision).resolves.toEqual({ allowed: false, reason: 'cancelled' })
    expect(
      broker.resolve({
        requestId: aborted.requestId,
        scopeKey: aborted.scopeKey,
        decision: 'approved'
      })
    ).toBe(false)
  })

  it('cancels only the selected scope and enforces its pending limit', async () => {
    const broker = new ApprovalBroker({ maxPendingPerScope: 1 })
    const first = broker.create(binding({ value: 1 }, 'scope-a'))
    const other = broker.create(binding({ value: 1 }, 'scope-b'))
    const firstDecision = broker.wait(first.requestId)

    expect(() => broker.create(binding({ value: 2 }, 'scope-a'))).toThrow(ApprovalCapacityError)
    broker.cancelScope('scope-a')
    await expect(firstDecision).resolves.toEqual({ allowed: false, reason: 'cancelled' })
    expect(
      broker.resolve({
        requestId: other.requestId,
        scopeKey: other.scopeKey,
        decision: 'approved'
      })
    ).toBe(true)
    broker.clear()
  })

  it('publishes only explicitly redacted display data', async () => {
    const broker = new ApprovalBroker()
    const events: ApprovalEvent[] = []
    broker.subscribe((event) => events.push(event))
    const pending = broker.create({
      ...binding({ credential: 'argument-secret' }),
      redactedDisplayData: { title: 'Update provider credential', providerId: 'provider-1' }
    })
    await Promise.resolve()

    const serializedEvent = JSON.stringify(events[0])
    expect(serializedEvent).toContain('Update provider credential')
    expect(serializedEvent).not.toContain('argument-secret')
    expect(serializedEvent).not.toContain('metadata-secret')
    expect(events[0]).toMatchObject({
      type: 'created',
      approval: {
        requestId: pending.requestId,
        argumentsHash: expect.stringMatching(/^[a-f0-9]{64}$/)
      }
    })
    expect(events[0]?.approval).not.toHaveProperty('argumentsPreview')
    broker.clear()
  })
})
