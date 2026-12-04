import { describe, expect, it, vi } from 'vitest'
import {
  AgentInvocationAdmission,
  AgentInvocationAdmissionAbortedError,
  AgentInvocationAdmissionClosedError,
  AgentInvocationAdmissionQueueFullError,
  type AgentInvocationAdmissionObservation
} from '@/agent/invocationAdmission'

const CORRELATION = {
  kind: 'live_delegation' as const,
  parentSessionId: 'parent_1',
  delegationId: 'delegation_1',
  turnId: 'turn_1'
}

describe('AgentInvocationAdmission', () => {
  it('enforces owner limits while allowing other owners to use global headroom', async () => {
    const admission = new AgentInvocationAdmission(3, 10)
    const first = await admission.acquire({ ownerId: 'workflow-a', maxActiveForOwner: 2 })
    const second = await admission.acquire({ ownerId: 'workflow-a', maxActiveForOwner: 2 })
    const queued = admission.acquire({ ownerId: 'workflow-a', maxActiveForOwner: 2 })
    const other = await admission.acquire({
      ownerId: 'orchestrator-b',
      maxActiveForOwner: 5
    })

    expect(admission.snapshot()).toMatchObject({
      capacity: 3,
      active: 3,
      pending: 1,
      pendingOwners: 1
    })

    other.release()
    await Promise.resolve()
    expect(admission.snapshot()).toMatchObject({ active: 2, pending: 1 })

    first.release()
    const queuedPermit = await queued
    expect(admission.snapshot()).toMatchObject({ active: 2, pending: 0 })

    second.release()
    queuedPermit.release()
    expect(admission.snapshot()).toMatchObject({ active: 0, pending: 0 })
  })

  it('removes an aborted waiter without consuming the next permit', async () => {
    const admission = new AgentInvocationAdmission(1, 10)
    const first = await admission.acquire({ ownerId: 'active' })
    const controller = new AbortController()
    const aborted = admission.acquire({
      ownerId: 'cancelled',
      signal: controller.signal
    })
    const next = admission.acquire({ ownerId: 'next' })

    controller.abort()
    await expect(aborted).rejects.toBeInstanceOf(AgentInvocationAdmissionAbortedError)
    expect(admission.snapshot().pending).toBe(1)

    first.release()
    const nextPermit = await next
    expect(admission.snapshot()).toMatchObject({ active: 1, pending: 0 })
    nextPermit.release()
  })

  it('bounds queued work and rejects new work after close', async () => {
    const admission = new AgentInvocationAdmission(1, 1)
    const active = await admission.acquire({ ownerId: 'active' })
    const queued = admission.acquire({ ownerId: 'queued' })

    await expect(admission.acquire({ ownerId: 'overflow' })).rejects.toBeInstanceOf(
      AgentInvocationAdmissionQueueFullError
    )
    const queuedRejection = expect(queued).rejects.toBeInstanceOf(
      AgentInvocationAdmissionClosedError
    )
    admission.close('Application is shutting down.')
    await queuedRejection
    await expect(admission.acquire({ ownerId: 'late' })).rejects.toThrow(
      'Application is shutting down.'
    )

    active.release()
    active.release()
    expect(admission.snapshot()).toMatchObject({
      active: 0,
      pending: 0,
      closed: true
    })
  })

  it('keeps an active lease retryable when an accounting invariant rejects release', async () => {
    const admission = new AgentInvocationAdmission(1, 1)
    const lease = admission.createLease({ ownerId: 'owner' })
    await lease.resume()
    const accounting = admission as unknown as {
      active: number
      activeByOwner: Map<string, number>
    }

    accounting.active = 0
    expect(() => lease.suspend()).toThrow('permit accounting underflow')
    expect(lease.state).toBe('active')
    accounting.active = 1
    lease.suspend()
    expect(lease.state).toBe('suspended')

    await lease.resume()
    accounting.activeByOwner.delete('owner')
    expect(() => lease.release()).toThrow('owner permit accounting underflow')
    expect(lease.state).toBe('active')
    accounting.activeByOwner.set('owner', 1)
    lease.release()
    expect(lease.state).toBe('released')
    expect(admission.snapshot().active).toBe(0)
  })

  it('cancels a queued lease when it is suspended or its owner is aborted', async () => {
    const admission = new AgentInvocationAdmission(1, 10)
    const active = await admission.acquire({ ownerId: 'active' })
    const suspendedLease = admission.createLease({ ownerId: 'suspended' })
    const suspendedResume = suspendedLease.resume()

    suspendedLease.suspend()
    const retriedResume = suspendedLease.resume()
    await expect(suspendedResume).rejects.toBeInstanceOf(AgentInvocationAdmissionAbortedError)
    expect(admission.snapshot()).toMatchObject({ active: 1, pending: 1 })

    active.release()
    await retriedResume
    expect(suspendedLease.state).toBe('active')
    suspendedLease.suspend()

    const controller = new AbortController()
    const abortedLease = admission.createLease({ ownerId: 'aborted', signal: controller.signal })
    const abortedResume = abortedLease.resume()
    controller.abort()
    await expect(abortedResume).rejects.toBeInstanceOf(AgentInvocationAdmissionAbortedError)
    expect(abortedLease.state).toBe('suspended')
    abortedLease.release()

    expect(admission.snapshot()).toMatchObject({ active: 0, pending: 0 })
  })

  it('does not run hostile correlation accessors or Proxy traps', async () => {
    const observe = vi.fn()
    const admission = new AgentInvocationAdmission(1, 1, { observe })
    let getterCalls = 0
    const correlation = { ...CORRELATION }
    Object.defineProperty(correlation, 'parentSessionId', {
      get() {
        getterCalls += 1
        admission.close('Accessor side effect')
        return 'hostile_parent'
      }
    })

    const permit = await admission.acquire({ ownerId: 'owner', correlation })
    expect(getterCalls).toBe(0)
    expect(admission.snapshot().active).toBe(1)
    permit.release()

    let proxyTrapCalls = 0
    const proxyCorrelation = new Proxy(CORRELATION, {
      getOwnPropertyDescriptor() {
        proxyTrapCalls += 1
        return undefined
      }
    })
    const proxyPermit = await admission.acquire({
      ownerId: 'owner',
      correlation: proxyCorrelation
    })
    expect(proxyTrapCalls).toBe(0)
    proxyPermit.release()
    await admission.flushObservations()

    expect(admission.snapshot().active).toBe(0)
    expect(observe).not.toHaveBeenCalled()
  })

  it.each(['parentSessionId', 'delegationId', 'turnId'] as const)(
    'drops correlation snapshots with an oversized %s',
    async (field) => {
      const observe = vi.fn()
      const admission = new AgentInvocationAdmission(1, 1, { observe })
      const permit = await admission.acquire({
        ownerId: 'owner',
        correlation: { ...CORRELATION, [field]: 'x'.repeat(257) }
      })

      permit.release()
      await admission.flushObservations()

      expect(observe).not.toHaveBeenCalled()
    }
  )

  it('omits intervals with invalid or backward clock endpoints', async () => {
    const measure = async (clockValues: number[]) => {
      const observations: AgentInvocationAdmissionObservation[] = []
      let clockIndex = 0
      const admission = new AgentInvocationAdmission(1, 1, {
        now: () => clockValues[clockIndex++],
        observe: (observation) => observations.push(observation)
      })
      const permit = await admission.acquire({ ownerId: 'owner', correlation: CORRELATION })
      permit.release()
      await admission.flushObservations()
      return { observations, snapshot: admission.snapshot() }
    }

    const invalidStart = await measure([Number.NaN, 100, 110])
    expect(invalidStart.snapshot.waitMs.samples).toBe(0)
    expect(invalidStart.snapshot.holdMs).toEqual({ samples: 1, p50: 10, p95: 10, max: 10 })
    expect(invalidStart.observations[0]).not.toHaveProperty('waitMs')

    const invalidGrant = await measure([100, Number.NaN, 110])
    expect(invalidGrant.snapshot.waitMs.samples).toBe(0)
    expect(invalidGrant.snapshot.holdMs.samples).toBe(0)
    expect(invalidGrant.observations[0]).not.toHaveProperty('waitMs')
    expect(invalidGrant.observations[1]).not.toHaveProperty('holdMs')

    const invalidRelease = await measure([100, 100, Number.NaN])
    expect(invalidRelease.snapshot.waitMs.samples).toBe(1)
    expect(invalidRelease.snapshot.holdMs.samples).toBe(0)
    expect(invalidRelease.observations[0]).toMatchObject({ waitMs: 0 })
    expect(invalidRelease.observations[1]).not.toHaveProperty('holdMs')

    const rollback = await measure([100, 90, 80])
    expect(rollback.snapshot.waitMs.samples).toBe(0)
    expect(rollback.snapshot.holdMs.samples).toBe(0)
    expect(rollback.observations[0]).not.toHaveProperty('waitMs')
    expect(rollback.observations[1]).not.toHaveProperty('holdMs')
  })

  it('reports correlated close rejections once before its terminal summary', async () => {
    const observations: AgentInvocationAdmissionObservation[] = []
    const admission = new AgentInvocationAdmission(1, 2, {
      observe: (observation) => observations.push(observation)
    })
    const active = await admission.acquire({ ownerId: 'active', correlation: CORRELATION })
    const firstQueued = admission.acquire({ ownerId: 'first', correlation: CORRELATION })
    const secondQueued = admission.acquire({ ownerId: 'second', correlation: CORRELATION })

    admission.close()
    await expect(firstQueued).rejects.toBeInstanceOf(AgentInvocationAdmissionClosedError)
    await expect(secondQueued).rejects.toBeInstanceOf(AgentInvocationAdmissionClosedError)
    await admission.flushObservations()

    expect(
      observations
        .filter((observation) => observation.type === 'rejected')
        .map((observation) => observation.reason)
    ).toEqual(['closed', 'closed'])
    expect(observations.at(-1)).toMatchObject({
      type: 'closed',
      active: 1,
      pending: 0,
      rejected: 2
    })

    active.release()
    await admission.flushObservations()
    expect(admission.snapshot()).toMatchObject({ active: 0, pending: 0, rejected: 2 })
  })
})
