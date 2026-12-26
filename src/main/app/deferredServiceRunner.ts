export type DeferredServiceTask = () => Promise<void>

/**
 * Runs long-lived daemon startup tasks off the main startup critical path on a
 * serial queue. Unlike startup batch jobs, daemon tasks are paused around database
 * maintenance and resumed afterwards rather than cancelled and re-scheduled.
 */
export class DeferredServiceRunner {
  private readonly queue: DeferredServiceTask[] = []
  private active: Promise<void> | null = null
  private kickoffPending = false
  private paused = false
  private disposed = false

  schedule(tasks: ReadonlyArray<DeferredServiceTask>): void {
    if (this.disposed) return
    this.queue.push(...tasks)
    if (this.kickoffPending) return
    this.kickoffPending = true
    setImmediate(() => {
      this.kickoffPending = false
      this.pump()
    })
  }

  async pause(): Promise<void> {
    this.paused = true
    await this.active
  }

  resume(): void {
    if (this.disposed || !this.paused) return
    this.paused = false
    this.pump()
  }

  async dispose(): Promise<void> {
    this.disposed = true
    this.queue.length = 0
    await this.active
  }

  private pump(): void {
    if (this.disposed || this.paused || this.active) return
    const task = this.queue.shift()
    if (!task) return

    this.active = Promise.resolve()
      .then(task)
      // Tasks own their error reporting; keep draining queued daemons on failure.
      .catch(() => undefined)
      .finally(() => {
        this.active = null
        this.pump()
      })
  }
}
