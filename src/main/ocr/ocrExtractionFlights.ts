import { OcrExtractionScheduler, type OcrExtractionPriority } from './ocrExtractionScheduler'

interface ExtractionFlight<Result> {
  readonly controller: AbortController
  readonly promise: Promise<Result>
  readonly key: string
  owners: number
  settled: boolean
}

export class OcrExtractionFlights<Result> {
  private readonly active = new Map<string, ExtractionFlight<Result>>()
  private readonly scheduler: OcrExtractionScheduler
  private readonly closeSchedulerOnClose: boolean

  constructor(
    options: { scheduler?: OcrExtractionScheduler; closeSchedulerOnClose?: boolean },
    private readonly cancelledError: () => Error,
    private readonly normalizeRuntimeError: (error: unknown) => Error
  ) {
    this.scheduler = options.scheduler ?? new OcrExtractionScheduler()
    this.closeSchedulerOnClose = options.closeSchedulerOnClose ?? true
  }

  get size(): number {
    return this.active.size
  }

  get(key: string) {
    return this.active.get(key)
  }

  start(
    key: string,
    priority: OcrExtractionPriority | undefined,
    run: (signal: AbortSignal) => Promise<Result>,
    onSettled?: () => void
  ): ExtractionFlight<Result> {
    const controller = new AbortController()
    const promise = this.scheduler.schedule(
      () => run(controller.signal),
      priority ?? 'interactive',
      controller.signal
    )
    const flight = { key, controller, promise, owners: 0, settled: false }
    this.active.set(key, flight)
    const finish = () => {
      flight.settled = true
      this.remove(flight)
      onSettled?.()
    }
    promise.then(finish, finish)
    return flight
  }

  join(flight: ExtractionFlight<Result>, signal?: AbortSignal): Promise<Result> {
    flight.owners += 1
    return new Promise((resolve, reject) => {
      let finished = false
      const finish = () => {
        if (finished) return
        finished = true
        signal?.removeEventListener('abort', onAbort)
        flight.owners -= 1
        if (flight.owners === 0 && !flight.settled) {
          flight.controller.abort()
          this.remove(flight)
        }
      }
      const onAbort = () => {
        finish()
        reject(this.cancelledError())
      }
      signal?.addEventListener('abort', onAbort, { once: true })
      if (signal?.aborted) {
        onAbort()
        return
      }
      flight.promise.then(
        (value) => {
          if (!finished) resolve(structuredClone(value))
          finish()
        },
        (error) => {
          if (!finished) reject(this.normalizeRuntimeError(error))
          finish()
        }
      )
    })
  }

  close(): void {
    for (const flight of this.active.values()) flight.controller.abort()
    if (this.closeSchedulerOnClose) this.scheduler.close()
  }

  private remove(flight: ExtractionFlight<Result>): void {
    if (this.active.get(flight.key) === flight) this.active.delete(flight.key)
  }
}
