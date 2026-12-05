export class EndpointOperationQueue {
  private readonly pending = new Map<string, Promise<void>>()

  constructor(private readonly isCurrentRun: (runId: number) => boolean) {}

  enqueue(endpointKey: string, runId: number, operation: () => Promise<void>): void {
    const previous = this.pending.get(endpointKey) ?? Promise.resolve()
    const next = previous
      .catch(() => undefined)
      .then(async () => {
        if (this.isCurrentRun(runId)) {
          await operation()
        }
      })
      .finally(() => {
        if (this.pending.get(endpointKey) === next) {
          this.pending.delete(endpointKey)
        }
      })
    this.pending.set(endpointKey, next)
  }

  clear(): void {
    this.pending.clear()
  }
}
