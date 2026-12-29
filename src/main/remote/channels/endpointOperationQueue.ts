import type { RemoteConversationExecution, RemoteQueuedMessage } from '../conversation/runner'
import { TELEGRAM_STREAM_POLL_INTERVAL_MS } from '../types'

const START_POLL_INTERVAL_MS = 100

const sleep = async (ms: number): Promise<void> => {
  await new Promise((resolve) => setTimeout(resolve, ms))
}

type EndpointOperation = {
  started: Promise<void>
  /** Stops that have to finish before this operation begins. */
  stops: Promise<void>[]
  /** Lets the queue go on before the operation has ended. */
  release: () => void
  ended: Promise<void>
}

/** A turn whose delivery stopped at a request that waits for an answer. */
type HeldTurn = {
  sessionId: string
  getRest: NonNullable<RemoteConversationExecution['getRest']>
  delivery: TurnDelivery
}

/** A message that the agent has not taken yet. Its operation goes on with `begin`. */
type QueuedTurn = {
  message: RemoteQueuedMessage
  operation: EndpointOperation
  begin: (execution: RemoteConversationExecution | null) => void
}

type EndpointState = {
  operations: EndpointOperation[]
  stops: Set<Promise<void>>
  held: Set<HeldTurn>
  queued: QueuedTurn[]
  nextCheck: NodeJS.Timeout | null
}

export type TurnDelivery = {
  deliver: (execution: RemoteConversationExecution) => Promise<void>
  /** False while the channel takes no more replies. The rest then waits for the next operation. */
  canDeliverRest?: () => boolean
}

const reportError = (error: unknown): void => {
  console.warn('[EndpointOperationQueue] Failed to finish an operation:', error)
}

/**
 * Runs the operations of a chat one after the other. No operation stays in the queue while it waits
 * for the agent to take a message or for the answer to a request, because that answer is an
 * operation too. What is left of such turns waits in `held` and `queued`, and `drain` goes on with
 * it, in order, before and after each operation.
 */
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
    let release: () => void = () => undefined
    const released = new Promise<void>((resolve) => (release = resolve))
    const entry: EndpointOperation = {
      started: new Promise((resolve) => (markStarted = resolve)),
      stops: [...endpoint.stops],
      release,
      ended: Promise.resolve()
    }
    endpoint.operations.push(entry)

    let isWaiting = false
    const previous = this.pending.get(endpointKey) ?? Promise.resolve()
    const next = previous
      .then(async () => {
        await Promise.all(entry.stops)
        if (endpoint.held.size > 0 || endpoint.queued.length > 0) {
          await this.drain(endpoint, runId)
          // A stop that came during that delivery was not meant for this operation.
          await Promise.all(entry.stops)
        }
        if (this.isCurrentRun(runId)) {
          entry.ended = operation(markStarted).catch(reportError)
          await Promise.race([entry.ended, released])
          isWaiting = await this.drain(endpoint, runId)
        }
      })
      .catch(reportError)
      .finally(() => {
        markStarted()
        endpoint.operations.splice(endpoint.operations.indexOf(entry), 1)
        if (isWaiting) this.scheduleCheck(endpointKey, endpoint, runId)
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
    // A message that waits for the agent may be about to start.
    if (endpoint.queued.length > 0 && endpoint.operations.length === 0) {
      this.enqueue(endpointKey, runId, async () => undefined)
    }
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
   * Delivers a turn from inside an operation. When the turn stops at a request, the queue is free to
   * take the answer. If the request is settled without the chat, the rest of the turn is delivered
   * later, but always before a newer turn.
   */
  async deliver(
    endpointKey: string,
    runId: number,
    turn: RemoteConversationExecution | RemoteQueuedMessage,
    delivery: TurnDelivery
  ): Promise<void> {
    if (!this.isCurrentRun(runId)) return
    const endpoint = this.getEndpoint(endpointKey)
    if (!('start' in turn)) {
      // The request can be settled after this operation began.
      await this.deliverRests(endpoint, runId)
      await this.deliverTurn(endpoint, runId, turn, delivery)
      return
    }

    const [operation] = endpoint.operations
    const execution = await new Promise<RemoteConversationExecution | null>((begin) => {
      endpoint.queued.push({ message: turn, operation, begin })
      operation.release()
    })
    if (execution) await this.deliverTurn(endpoint, runId, execution, delivery)
  }

  private async deliverTurn(
    endpoint: EndpointState,
    runId: number,
    execution: RemoteConversationExecution,
    delivery: TurnDelivery
  ): Promise<void> {
    await delivery.deliver(execution)

    const { sessionId, getRest } = execution
    if (getRest && this.isCurrentRun(runId)) {
      endpoint.held.add({ sessionId, getRest, delivery })
    }
  }

  /**
   * Delivers what is left of earlier turns, then starts the messages that wait for the agent.
   * True when it has to look again later, because a request is open or the agent is busy.
   */
  private async drain(endpoint: EndpointState, runId: number): Promise<boolean> {
    while (this.isCurrentRun(runId)) {
      const waiting = await this.deliverRests(endpoint, runId)
      const [first] = endpoint.queued
      if (!first) return waiting.size > 0
      if (waiting.has(first.message.sessionId)) return true

      // A stop that came during the delivery of a rest was not meant for this message.
      await Promise.all(endpoint.operations[0]?.stops ?? [])
      if (!this.isCurrentRun(runId)) return false
      const execution = await first.message.start(() => this.isCurrentRun(runId))
      if (!execution) return true

      endpoint.queued.shift()
      await this.runFirst(endpoint, async () => {
        first.begin(execution)
        await first.operation.ended
      })
    }
    return false
  }

  /** Gives the sessions with an open request. No rest is delivered while there is one. */
  private async deliverRests(endpoint: EndpointState, runId: number): Promise<Set<string>> {
    for (;;) {
      const waiting = new Set<string>()
      let next: { turn: HeldTurn; execution: RemoteConversationExecution } | null = null
      for (const turn of endpoint.held) {
        const execution = await this.getRest(endpoint, turn)
        if (execution === 'waiting') {
          waiting.add(turn.sessionId)
        } else if (execution && !next && turn.delivery.canDeliverRest?.() !== false) {
          next = { turn, execution }
        }
      }
      // The answer to a request has to find the queue free, and a rest can take long.
      if (!next || waiting.size > 0 || !this.isCurrentRun(runId)) return waiting

      const { turn, execution } = next
      endpoint.held.delete(turn)
      await this.runFirst(endpoint, async () => {
        await this.deliverTurn(endpoint, runId, execution, turn.delivery).catch(reportError)
      })
    }
  }

  /** Runs a delivery ahead of the current operation, as one of its own that a stop can find. */
  private async runFirst(endpoint: EndpointState, run: () => Promise<void>): Promise<void> {
    const done = Promise.resolve()
    const entry: EndpointOperation = {
      started: done,
      stops: [],
      release: () => undefined,
      ended: done
    }
    endpoint.operations.unshift(entry)
    await run()
    endpoint.operations.splice(endpoint.operations.indexOf(entry), 1)
  }

  private async getRest(endpoint: EndpointState, turn: HeldTurn): ReturnType<HeldTurn['getRest']> {
    const rest = await turn.getRest().catch((error: unknown) => {
      reportError(error)
      return null
    })
    if (!rest) endpoint.held.delete(turn)
    return rest
  }

  /** Drains again after a while, also when no further message comes. */
  private scheduleCheck(endpointKey: string, endpoint: EndpointState, runId: number): void {
    if (endpoint.nextCheck || !this.isCurrentRun(runId)) return
    endpoint.nextCheck = setTimeout(() => {
      endpoint.nextCheck = null
      if (this.isCurrentRun(runId)) this.enqueue(endpointKey, runId, async () => undefined)
    }, TELEGRAM_STREAM_POLL_INTERVAL_MS)
  }

  clear(): void {
    for (const { nextCheck, queued } of this.endpoints.values()) {
      if (nextCheck) clearTimeout(nextCheck)
      for (const turn of queued) turn.begin(null)
    }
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
      endpoint = {
        operations: [],
        stops: new Set(),
        held: new Set(),
        queued: [],
        nextCheck: null
      }
      this.endpoints.set(endpointKey, endpoint)
    }
    return endpoint
  }

  private releaseEndpoint(endpointKey: string, endpoint: EndpointState): void {
    if (
      endpoint.operations.length === 0 &&
      endpoint.stops.size === 0 &&
      endpoint.held.size === 0 &&
      endpoint.queued.length === 0 &&
      !endpoint.nextCheck &&
      this.endpoints.get(endpointKey) === endpoint
    ) {
      this.endpoints.delete(endpointKey)
    }
  }
}
