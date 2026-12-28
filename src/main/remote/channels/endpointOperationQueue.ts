type EndpointOperation = {
  started: Promise<void>
  /** Stops that have to finish before this operation begins. */
  stops: Promise<void>[]
}

type EndpointState = {
  operations: EndpointOperation[]
  stops: Set<Promise<void>>
}

export class EndpointOperationQueue {
  private readonly pending = new Map<string, Promise<void>>()
  private readonly endpoints = new Map<string, EndpointState>()

  constructor(private readonly isCurrentRun: (runId: number) => boolean) {}

  /** An operation that can be stopped calls `markStarted` as soon as a stop would find it. */
  enqueue(
    endpointKey: string,
    runId: number,
    operation: (markStarted: () => void) => Promise<void>
  ): void {
    const endpoint = this.getEndpoint(endpointKey)
    let markStarted: () => void = () => undefined
    const entry: EndpointOperation = {
      started: new Promise((resolve) => (markStarted = resolve)),
      stops: [...endpoint.stops]
    }
    endpoint.operations.push(entry)

    const previous = this.pending.get(endpointKey) ?? Promise.resolve()
    const next = previous
      .catch(() => undefined)
      .then(async () => {
        await Promise.all(entry.stops)
        if (this.isCurrentRun(runId)) {
          await operation(markStarted)
        }
      })
      .finally(() => {
        markStarted()
        endpoint.operations.splice(endpoint.operations.indexOf(entry), 1)
        this.releaseEndpoint(endpointKey, endpoint)
        if (this.pending.get(endpointKey) === next) {
          this.pending.delete(endpointKey)
        }
      })
    this.pending.set(endpointKey, next)
  }

  /**
   * Skips the queue, but waits until the operation at its head has started, so that the stop finds
   * something to cancel. Later operations begin after the stop and are not cancelled by it.
   */
  enqueueStop(endpointKey: string, runId: number, stop: () => Promise<void>): void {
    const endpoint = this.getEndpoint(endpointKey)
    const [current, ...waiting] = endpoint.operations
    const next = Promise.resolve(current?.started)
      .then(async () => {
        if (this.isCurrentRun(runId)) {
          await stop()
        }
      })
      .catch(() => undefined)
      .finally(() => {
        endpoint.stops.delete(next)
        this.releaseEndpoint(endpointKey, endpoint)
      })
    endpoint.stops.add(next)
    for (const operation of waiting) {
      operation.stops.push(next)
    }
  }

  clear(): void {
    this.pending.clear()
    this.endpoints.clear()
  }

  private getEndpoint(endpointKey: string): EndpointState {
    let endpoint = this.endpoints.get(endpointKey)
    if (!endpoint) {
      endpoint = { operations: [], stops: new Set() }
      this.endpoints.set(endpointKey, endpoint)
    }
    return endpoint
  }

  private releaseEndpoint(endpointKey: string, endpoint: EndpointState): void {
    if (
      endpoint.operations.length === 0 &&
      endpoint.stops.size === 0 &&
      this.endpoints.get(endpointKey) === endpoint
    ) {
      this.endpoints.delete(endpointKey)
    }
  }
}
