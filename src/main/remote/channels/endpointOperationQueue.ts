import type { RemoteConversationExecution } from '../conversation/runner'
import { TELEGRAM_STREAM_POLL_INTERVAL_MS } from '../types'

const START_POLL_INTERVAL_MS = 100

const sleep = async (ms: number): Promise<void> => {
  await new Promise((resolve) => setTimeout(resolve, ms))
}

type EndpointOperation = {
  started: Promise<void>
  /** Stops that have to finish before this operation begins. */
  stops: Promise<void>[]
}

/** A turn whose delivery stopped at a request that waits for an answer. */
type HeldTurn = {
  runId: number
  getRest: NonNullable<RemoteConversationExecution['getRest']>
  delivery: TurnDelivery
}

type EndpointState = {
  operations: EndpointOperation[]
  stops: Set<Promise<void>>
  held: Set<HeldTurn>
}

export type TurnDelivery = {
  deliver: (execution: RemoteConversationExecution) => Promise<void>
  /** False while the channel takes no more replies. The rest then waits for the next operation. */
  canDeliverRest?: () => boolean
}

const reportRestError = (error: unknown): void => {
  console.warn('[EndpointOperationQueue] Failed to deliver the rest of a turn:', error)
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
        if (endpoint.held.size > 0) {
          await this.deliverRests(endpointKey, runId)
          // A stop that came during that delivery was not meant for this operation.
          await Promise.all(entry.stops)
        }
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
   * Delivers a turn. When it stops at a request, the endpoint is free to take the answer. If the
   * request is settled without the chat, the rest of the turn is delivered later, but always before
   * a newer turn.
   */
  async deliver(
    endpointKey: string,
    runId: number,
    execution: RemoteConversationExecution,
    delivery: TurnDelivery
  ): Promise<void> {
    // The request can be settled after this operation began, and the agent then took its message.
    if (this.getEndpoint(endpointKey).held.size > 0) {
      await this.deliverRests(endpointKey, runId)
    }
    await this.deliverTurn(endpointKey, runId, execution, delivery)
  }

  private async deliverTurn(
    endpointKey: string,
    runId: number,
    execution: RemoteConversationExecution,
    delivery: TurnDelivery
  ): Promise<void> {
    await delivery.deliver(execution)

    const { getRest } = execution
    if (getRest && this.isCurrentRun(runId)) {
      const turn: HeldTurn = { runId, getRest, delivery }
      this.getEndpoint(endpointKey).held.add(turn)
      void this.watchHeldTurn(endpointKey, turn)
    }
  }

  /** Asks for the delivery of the rest, also when no further message comes. */
  private async watchHeldTurn(endpointKey: string, turn: HeldTurn): Promise<void> {
    const endpoint = this.getEndpoint(endpointKey)
    while (this.isCurrentRun(turn.runId) && endpoint.held.has(turn)) {
      const rest = await this.getRest(endpoint, turn)
      if (rest !== 'waiting') {
        if (rest) this.enqueue(endpointKey, turn.runId, async () => undefined)
        this.releaseEndpoint(endpointKey, endpoint)
        return
      }
      await sleep(TELEGRAM_STREAM_POLL_INTERVAL_MS)
    }
  }

  /** Delivers what is left of earlier turns, each as an operation of its own that a stop can find. */
  private async deliverRests(endpointKey: string, runId: number): Promise<void> {
    if (!this.isCurrentRun(runId)) return
    const endpoint = this.getEndpoint(endpointKey)
    const rests: { turn: HeldTurn; execution: RemoteConversationExecution }[] = []
    for (const turn of endpoint.held) {
      const execution = await this.getRest(endpoint, turn)
      // The answer to a request has to find the queue free, and a rest can take long.
      if (execution === 'waiting') return
      if (execution) rests.push({ turn, execution })
    }

    for (const { turn, execution } of rests) {
      if (!this.isCurrentRun(runId)) return
      if (turn.delivery.canDeliverRest?.() === false) continue

      endpoint.held.delete(turn)
      const entry: EndpointOperation = { started: Promise.resolve(), stops: [] }
      endpoint.operations.unshift(entry)
      await this.deliverTurn(endpointKey, runId, execution, turn.delivery).catch(reportRestError)
      endpoint.operations.splice(endpoint.operations.indexOf(entry), 1)
    }
  }

  private async getRest(endpoint: EndpointState, turn: HeldTurn): ReturnType<HeldTurn['getRest']> {
    const rest = await turn.getRest().catch((error: unknown) => {
      reportRestError(error)
      return null
    })
    if (!rest) endpoint.held.delete(turn)
    return rest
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
      endpoint = { operations: [], stops: new Set(), held: new Set() }
      this.endpoints.set(endpointKey, endpoint)
    }
    return endpoint
  }

  private releaseEndpoint(endpointKey: string, endpoint: EndpointState): void {
    if (
      endpoint.operations.length === 0 &&
      endpoint.stops.size === 0 &&
      endpoint.held.size === 0 &&
      this.endpoints.get(endpointKey) === endpoint
    ) {
      this.endpoints.delete(endpointKey)
    }
  }
}
