import { describe, expect, it, vi } from 'vitest'

import { OcrExtractionScheduler } from '../../../src/main/ocr/ocrExtractionScheduler'

function deferred() {
  let resolve!: () => void
  const promise = new Promise<void>((done) => {
    resolve = done
  })
  return { promise, resolve }
}

describe('OcrExtractionScheduler', () => {
  it('does not starve queued background work', async () => {
    const scheduler = new OcrExtractionScheduler()
    const gate = deferred()
    const order: string[] = []
    const active = scheduler.schedule(() => gate.promise, 'interactive')
    const background = scheduler.schedule(async () => {
      order.push('background')
    }, 'background')
    const interactive = Array.from({ length: 5 }, (_, index) =>
      scheduler.schedule(async () => {
        order.push(`interactive-${index}`)
      }, 'interactive')
    )

    gate.resolve()
    await Promise.all([active, background, ...interactive])

    expect(order.indexOf('background')).toBeLessThan(order.indexOf('interactive-4'))
  })

  it('removes cancelled work before it starts', async () => {
    const scheduler = new OcrExtractionScheduler()
    const gate = deferred()
    const active = scheduler.schedule(() => gate.promise, 'interactive')
    const controller = new AbortController()
    const task = vi.fn(async () => undefined)
    const cancelled = scheduler.schedule(task, 'interactive', controller.signal)

    controller.abort()
    await expect(cancelled).rejects.toMatchObject({ code: 'cancelled' })
    gate.resolve()
    await active
    expect(task).not.toHaveBeenCalled()
  })
})
