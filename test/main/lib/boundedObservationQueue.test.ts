import { describe, expect, it, vi } from 'vitest'
import { BoundedObservationQueue } from '@/lib/boundedObservationQueue'

type Observation = { type: 'event'; id: number } | { type: 'dropped'; droppedCount: number }

function createManualScheduler() {
  const pending: Array<() => void> = []
  const schedule = vi.fn((drain: () => void) => pending.push(drain))
  const drainAll = () => {
    while (pending.length > 0) pending.shift()?.()
  }
  return { drainAll, pending, schedule }
}

describe('BoundedObservationQueue', () => {
  it('does not enqueue or schedule disabled observations and resumes with future events only', async () => {
    let enabled = false
    const observations: Observation[] = []
    const scheduler = createManualScheduler()
    const queue = new BoundedObservationQueue<Observation>({
      enabled: () => enabled,
      observe: (observation) => observations.push(observation),
      schedule: scheduler.schedule
    })

    expect(queue.enqueue({ type: 'event', id: 1 })).toBe(false)
    expect(scheduler.schedule).not.toHaveBeenCalled()
    await queue.flush()

    enabled = true
    expect(queue.enqueue({ type: 'event', id: 2 })).toBe(true)
    const flushed = queue.flush()
    expect(scheduler.schedule).toHaveBeenCalledOnce()
    expect(observations).toEqual([])
    scheduler.drainAll()
    await flushed

    expect(observations).toEqual([{ type: 'event', id: 2 }])
    expect(queue.droppedCount).toBe(0)
  })

  it('contains enablement and scheduler failures', async () => {
    const rejectedObserver = vi.fn(() => Promise.reject(new Error('observer failed')))
    const disabled = new BoundedObservationQueue<number>({
      enabled: () => {
        throw new Error('enablement failed')
      },
      observe: rejectedObserver
    })
    expect(disabled.enqueue(1)).toBe(false)
    await disabled.flush()
    expect(rejectedObserver).not.toHaveBeenCalled()

    const unscheduled = new BoundedObservationQueue<number>({
      capacity: 2,
      observe: rejectedObserver,
      schedule: () => {
        throw new Error('scheduler failed')
      }
    })
    expect(() => unscheduled.enqueue(1)).not.toThrow()
    await unscheduled.flush()
    expect(unscheduled.droppedCount).toBe(1)
    expect(rejectedObserver).not.toHaveBeenCalled()
  })
})
