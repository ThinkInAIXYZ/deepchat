import { afterEach, describe, expect, it, vi } from 'vitest'

function createDeferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

describe('StartupWorkloadCoordinator', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('distinguishes expected cancellation from workload failure', async () => {
    const { isStartupWorkloadCancellation } = await import('@/app/startupWorkloadCoordinator')
    const cancellation = new Error('cancelled')
    cancellation.name = 'AbortError'

    expect(isStartupWorkloadCancellation(cancellation)).toBe(true)
    expect(isStartupWorkloadCancellation(new Error('migration failed'))).toBe(false)
    expect(isStartupWorkloadCancellation({ name: 'AbortError' })).toBe(true)
  })

  it('prefers higher-priority pending work when a resource lane frees up', async () => {
    const { StartupWorkloadCoordinator } = await import('@/app/startupWorkloadCoordinator')
    const coordinator = new StartupWorkloadCoordinator()
    coordinator.createRun('main')

    const blocker = createDeferred<void>()
    const interactiveDone = createDeferred<void>()
    const backgroundDone = createDeferred<void>()
    const startOrder: string[] = []

    const blockerTask = coordinator.scheduleTask({
      id: 'blocker',
      target: 'main',
      phase: 'deferred',
      resource: 'cpu',
      labelKey: 'startup.blocker',
      run: async () => {
        startOrder.push('blocker')
        await blocker.promise
      }
    })

    await new Promise((resolve) => setImmediate(resolve))

    const backgroundTask = coordinator.scheduleTask({
      id: 'background',
      target: 'main',
      phase: 'background',
      resource: 'cpu',
      labelKey: 'startup.background',
      visibleId: 'main.provider.warmup',
      run: async () => {
        startOrder.push('background')
        backgroundDone.resolve()
      }
    })

    const interactiveTask = coordinator.scheduleTask({
      id: 'interactive',
      target: 'main',
      phase: 'interactive',
      resource: 'cpu',
      labelKey: 'startup.interactive',
      visibleId: 'main.session.firstPage',
      run: async () => {
        startOrder.push('interactive')
        interactiveDone.resolve()
      }
    })

    blocker.resolve()

    await Promise.all([blockerTask, interactiveDone.promise, backgroundDone.promise])
    await Promise.all([interactiveTask, backgroundTask])

    expect(startOrder).toEqual(['blocker', 'interactive', 'background'])
  })

  it('cancels visible settings tasks and publishes the cancelled state', async () => {
    const { StartupWorkloadCoordinator } = await import('@/app/startupWorkloadCoordinator')
    const coordinator = new StartupWorkloadCoordinator()
    const published = vi.fn()
    coordinator.subscribe(published)
    coordinator.createRun('settings')

    const started = createDeferred<void>()

    const taskPromise = coordinator.scheduleTask({
      id: 'settings.providers.summary',
      target: 'settings',
      phase: 'interactive',
      resource: 'io',
      labelKey: 'startup.settings.providers.summary',
      visibleId: 'settings.providers.summary',
      run: async ({ signal }) => {
        started.resolve()
        await new Promise<void>((_, reject) => {
          signal.addEventListener(
            'abort',
            () => {
              const error = new Error('aborted')
              error.name = 'AbortError'
              reject(error)
            },
            { once: true }
          )
        })
      }
    })

    await started.promise
    coordinator.cancelTarget('settings')

    await expect(taskPromise).rejects.toMatchObject({ name: 'AbortError' })

    const lastPayload = published.mock.calls.at(-1)?.[0]
    expect(lastPayload).toEqual(
      expect.objectContaining({
        target: 'settings',
        tasks: [
          expect.objectContaining({
            id: 'settings.providers.summary',
            state: 'cancelled'
          })
        ]
      })
    )
  })
})
