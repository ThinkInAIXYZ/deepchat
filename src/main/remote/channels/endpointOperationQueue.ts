import type { RemoteConversationExecution } from '../conversation/runner'

const START_POLL_INTERVAL_MS = 100

const sleep = async (ms: number): Promise<void> => {
  await new Promise((resolve) => setTimeout(resolve, ms))
}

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
   *
   * An ACP agent returns only when its answer is done, so the operation cannot report its own start.
   * `isRunning` tells that the turn has begun.
   */
  enqueueStop(
    endpointKey: string,
    runId: number,
    stop: () => Promise<void>,
    isRunning: () => Promise<boolean>
  ): void {
    const endpoint = this.getEndpoint(endpointKey)
    const [current, ...waiting] = endpoint.operations
    const next = this.waitForStart(current, runId, isRunning)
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

  /**
   * Delivers a turn. When it stops at a request that the chat does not answer in time, the rest is
   * delivered later, as an operation of its own, so that the endpoint can take the answer meanwhile.
   */
  async deliver(
    endpointKey: string,
    runId: number,
    execution: RemoteConversationExecution,
    deliver: (execution: RemoteConversationExecution) => Promise<void>
  ): Promise<void> {
    await deliver(execution)

    const reportError = (error: unknown): void => {
      console.warn('[EndpointOperationQueue] Failed to deliver the rest of a turn:', error)
    }
    void execution
      .continueWithoutReply?.(() => this.isCurrentRun(runId))
      .then((rest) => {
        if (rest) {
          this.enqueue(endpointKey, runId, async (markStarted) => {
            markStarted()
            await this.deliver(endpointKey, runId, rest, deliver).catch(reportError)
          })
        }
      })
      .catch(reportError)
  }

  clear(): void {
    this.pending.clear()
    this.endpoints.clear()
  }

  private async waitForStart(
    operation: EndpointOperation | undefined,
    runId: number,
    isRunning: () => Promise<boolean>
  ): Promise<void> {
    let started = !operation
    const markedStarted = operation?.started.then(() => {
      started = true
    })
    // Lets an operation that has already reported its start pass without a look at the session.
    await Promise.resolve()

    while (!started && this.isCurrentRun(runId) && !(await isRunning().catch(() => false))) {
      await Promise.race([markedStarted, sleep(START_POLL_INTERVAL_MS)])
    }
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
