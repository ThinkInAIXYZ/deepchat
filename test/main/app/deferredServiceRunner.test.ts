import { describe, expect, it } from 'vitest'
import { DeferredServiceRunner } from '../../../src/main/app/deferredServiceRunner'

function createDeferred(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void
  const promise = new Promise<void>((r) => {
    resolve = r
  })
  return { promise, resolve }
}

async function flushTurns(count = 3): Promise<void> {
  for (let i = 0; i < count; i += 1) {
    await new Promise<void>((resolve) => setImmediate(resolve))
  }
}

describe('DeferredServiceRunner', () => {
  it('starts after the current turn and runs tasks serially', async () => {
    const runner = new DeferredServiceRunner()
    const calls: string[] = []
    const gate = createDeferred()

    runner.schedule([
      async () => {
        calls.push('first:start')
        await gate.promise
        calls.push('first:end')
      },
      async () => {
        calls.push('second')
      }
    ])

    expect(calls).toEqual([])
    await flushTurns(1)
    expect(calls).toEqual(['first:start'])

    gate.resolve()
    await flushTurns()
    expect(calls).toEqual(['first:start', 'first:end', 'second'])
  })

  it('pause waits for the active task and resumes queued tasks exactly once', async () => {
    const runner = new DeferredServiceRunner()
    const calls: string[] = []
    const gate = createDeferred()

    runner.schedule([
      async () => {
        calls.push('first:start')
        await gate.promise
        calls.push('first:end')
      },
      async () => {
        calls.push('second')
      }
    ])
    await flushTurns(1)

    let pauseFinished = false
    const pausing = runner.pause().then(() => {
      pauseFinished = true
    })
    await flushTurns()
    expect(pauseFinished).toBe(false)
    expect(calls).toEqual(['first:start'])

    gate.resolve()
    await pausing
    expect(calls).toEqual(['first:start', 'first:end'])

    await flushTurns()
    expect(calls).toEqual(['first:start', 'first:end'])

    runner.resume()
    await flushTurns()
    runner.resume()
    await flushTurns()
    expect(calls).toEqual(['first:start', 'first:end', 'second'])
  })

  it('dispose waits for the active task before shutdown stops services and never restarts queued ones', async () => {
    const runner = new DeferredServiceRunner()
    const calls: string[] = []
    const gate = createDeferred()
    let serviceRunning = false

    runner.schedule([
      async () => {
        await gate.promise
        serviceRunning = true
      },
      async () => {
        calls.push('queued')
      }
    ])
    await flushTurns(1)

    let disposeFinished = false
    const shuttingDown = (async () => {
      await runner.dispose()
      disposeFinished = true
      serviceRunning = false
    })()
    await flushTurns()
    expect(disposeFinished).toBe(false)
    expect(serviceRunning).toBe(false)

    gate.resolve()
    await shuttingDown
    expect(serviceRunning).toBe(false)

    runner.resume()
    runner.schedule([
      async () => {
        calls.push('after-dispose')
      }
    ])
    await flushTurns()

    expect(calls).toEqual([])
  })

  it('keeps draining remaining tasks if one rejects', async () => {
    const runner = new DeferredServiceRunner()
    const calls: string[] = []

    runner.schedule([
      async () => {
        throw new Error('boom')
      },
      async () => {
        calls.push('after-error')
      }
    ])
    await flushTurns()

    expect(calls).toEqual(['after-error'])
  })
})
