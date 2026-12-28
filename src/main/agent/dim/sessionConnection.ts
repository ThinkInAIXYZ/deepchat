import { randomUUID } from 'node:crypto'
import type { JsonValue } from '@shared/contracts/json'
import { DimMethodError, type DimPluginClient } from './pluginClient'

export interface DimSessionRef {
  sessionId: string
  branchId: string
}
export interface DimEvent {
  id: string
  sequence: number | string
  create_at: number
  tags?: string[]
  parent_call_id?: string
  type: string
  name: string
  data: Record<string, JsonValue>
}

/** A failed attempt with a budget hands control back to context preparation. */
export function isDimRecoveryAttempt(event: DimEvent): boolean {
  return (
    event.type === 'step' &&
    event.name === 'model-output-end' &&
    event.data.status === 'failed' &&
    event.data.budget != null
  )
}

export interface DimInputReceipt {
  inputId: string
  sequence: number | string
}
interface HistoryPage {
  through: number | string
  events: DimEvent[]
}
interface Notice {
  method: string
  params: { watchId: string; event?: DimEvent }
}

export function dimSequence(value: number | string): bigint {
  if (
    (typeof value === 'number' && (!Number.isSafeInteger(value) || value < 0)) ||
    !/^\d+$/.test(String(value))
  ) {
    throw new Error('Invalid dim timeline position')
  }
  const result = BigInt(value)
  if (result > 18446744073709551615n) throw new Error('dim timeline position exceeds u64')
  return result
}

const EVENT_NOTIFICATIONS = new Set(['deepchat.native_events.event', 'deepchat.host.event'])
const GAP_NOTIFICATIONS = new Set(['deepchat.native_events.gap', 'deepchat.host.gap'])

function isUnknownMethodError(error: unknown): boolean {
  if (!(error instanceof DimMethodError)) return false
  if (error.code === -32601) return true
  return (
    !!error.data &&
    typeof error.data === 'object' &&
    !Array.isArray(error.data) &&
    error.data.appError === 'unknown_method'
  )
}

export class DimSessionConnection {
  private watchId: string | null = null
  private subscriptionNamespace: 'deepchat.native_events' | 'deepchat.host' = 'deepchat.host'
  private reading = false
  private started = false
  private refreshScheduled = false
  private stopped = false
  private terminalError: unknown = null
  private through: bigint
  private work: Promise<void> = Promise.resolve()
  private needsCatchup = false
  private idling: Promise<void> | null = null

  constructor(
    private readonly client: Pick<DimPluginClient, 'call' | 'on' | 'off'>,
    readonly ref: DimSessionRef,
    private readonly consume: (event: DimEvent) => void | Promise<void>,
    private readonly failed: (error: unknown) => void,
    through: number | string = 0
  ) {
    this.through = dimSequence(through)
  }

  get cursor(): string {
    return this.through.toString()
  }

  private readonly notice = (message: Notice): void => {
    if (
      this.stopped ||
      (!EVENT_NOTIFICATIONS.has(message.method) && !GAP_NOTIFICATIONS.has(message.method))
    )
      return
    if (this.watchId && message.params.watchId !== this.watchId) return
    if (!this.watchId) {
      this.needsCatchup = true
      return
    }
    if (GAP_NOTIFICATIONS.has(message.method)) {
      this.reportFailure(new Error('dim event subscription overflowed; reconnect and catch up'))
      return
    }
    this.needsCatchup = true
    this.refresh()
  }

  private refresh(): void {
    if (this.reading || this.refreshScheduled || this.stopped) return
    this.refreshScheduled = true
    void this.synchronize()
      .finally(() => {
        this.refreshScheduled = false
        if (this.needsCatchup) this.refresh()
      })
      .catch(() => {})
  }

  private readonly disconnected = (): void =>
    this.reportFailure(
      new Error('dim session connection ended; its accepted input outcome must be queried')
    )

  async start(): Promise<void> {
    if (this.started) throw new Error('dim session reader already started')
    this.started = true
    this.reading = true
    this.client.on('notification', this.notice)
    this.client.on('disconnected', this.disconnected)
    try {
      const subscription = await this.subscribe()
      this.subscriptionNamespace = subscription.namespace
      this.watchId = subscription.watchId
      do {
        this.needsCatchup = false
        await this.catchUp()
      } while (this.needsCatchup)
      this.reading = false
    } catch (error) {
      await this.close()
      throw error
    }
  }

  private async subscribe(): Promise<{
    namespace: 'deepchat.native_events' | 'deepchat.host'
    watchId: string
  }> {
    try {
      const reply = await this.client.call<{ watchId?: string }>(
        'deepchat.native_events.subscribe',
        this.ref as unknown as JsonValue
      )
      if (typeof reply?.watchId === 'string' && reply.watchId) {
        return { namespace: 'deepchat.native_events', watchId: reply.watchId }
      }
    } catch (error) {
      if (!isUnknownMethodError(error)) throw error
    }
    const { watchId } = await this.client.call<{ watchId: string }>(
      'deepchat.host.subscribe',
      this.ref as unknown as JsonValue
    )
    return { namespace: 'deepchat.host', watchId }
  }

  async send(
    text: string,
    options: { mode?: 'queue' | 'steer' | 'append'; submissionId?: string } = {}
  ): Promise<DimInputReceipt> {
    return this.input([{ type: 'text', text }], options)
  }

  async input(
    content: JsonValue[],
    options: { mode?: 'queue' | 'steer' | 'append'; submissionId?: string } = {}
  ): Promise<DimInputReceipt> {
    if (this.stopped || !this.started) throw new Error('dim session reader is not connected')
    return this.client.call('deepchat.host.input', {
      ...this.ref,
      mode: options.mode ?? 'queue',
      submissionId: options.submissionId ?? randomUUID(),
      rawBlocks: [],
      content
    })
  }

  lookup(
    submissionId: string
  ): Promise<{ status: 'accepted' | 'unknown'; inputId?: string; sequence?: number | string }> {
    return this.client.call('deepchat.host.lookup', { ...this.ref, submissionId })
  }

  waitIdle(): Promise<void> {
    if (this.idling) return this.idling
    const idling = this.finishIdle()
    this.idling = idling
    void idling
      .finally(() => {
        if (this.idling === idling) this.idling = null
      })
      .catch(() => {})
    return idling
  }

  private async finishIdle(): Promise<void> {
    await this.client.call('deepchat.host.idle', { ...this.ref })
    await this.synchronize()
  }

  synchronize(): Promise<void> {
    const operation = this.work.then(() => this.synchronizeCommitted())
    this.work = operation.catch((error) => this.reportFailure(error))
    return operation
  }
  private async synchronizeCommitted(): Promise<void> {
    this.reading = true
    if (this.stopped) {
      if (this.terminalError instanceof Error) throw this.terminalError
      throw new Error('dim reader stopped before completing its projection')
    }
    try {
      do {
        this.needsCatchup = false
        await this.catchUp()
      } while (this.needsCatchup)
    } catch (error) {
      this.reportFailure(error)
      throw error
    } finally {
      this.reading = false
    }
  }

  async stopGeneration(): Promise<void> {
    await this.client.call('deepchat.host.stop', { ...this.ref })
  }

  async close(): Promise<void> {
    this.stopped = true
    this.client.off('notification', this.notice)
    this.client.off('disconnected', this.disconnected)
    const watchId = this.watchId
    this.watchId = null
    if (watchId)
      await this.client
        .call(`${this.subscriptionNamespace}.unsubscribe`, { watchId })
        .catch(() => {})
    await this.work
  }

  private async catchUp(): Promise<void> {
    // Native hosts register both methods together. Avoid relaying large pages through the JS plugin.
    const historyMethod =
      this.subscriptionNamespace === 'deepchat.native_events'
        ? 'deepchat.native_storage.history'
        : 'deepchat.storage.history'
    let through: string | undefined
    while (!this.stopped) {
      const page = await this.client.call<HistoryPage>(historyMethod, {
        ...this.ref,
        after: this.cursor,
        limit: 200,
        ...(through ? { through } : {})
      })
      through ??= String(page.through)
      for (const event of page.events) await this.accept(event)
      if (this.through >= dimSequence(through) || page.events.length === 0) return
    }
  }

  private async accept(event: DimEvent): Promise<void> {
    if (this.stopped || dimSequence(event.sequence) <= this.through) return
    await this.consume(event)
    this.through = dimSequence(event.sequence)
  }

  private reportFailure(error: unknown): void {
    if (this.stopped) return
    this.stopped = true
    if (this.terminalError === null) this.terminalError = error
    this.client.off('notification', this.notice)
    this.client.off('disconnected', this.disconnected)
    if (this.watchId) {
      const watchId = this.watchId
      this.watchId = null
      void this.client
        .call(`${this.subscriptionNamespace}.unsubscribe`, { watchId })
        .catch(() => {})
    }
    this.failed(error)
  }
}
