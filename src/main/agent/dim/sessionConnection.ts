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
export interface DimInputReceipt {
  inputId: string
  sequence: number | string
}
export interface DimModelToolProgress {
  callId: string
  name: string
  arguments: string
}
export interface DimModelRetryProgress {
  attempt: number
  maxAttempts: number
  retryAtMs: number
  kind?: string
  reason?: string | null
}
export interface DimModelProgressNotice {
  sessionId: string
  branchId: string
  turnId: string | null
  requestId: string | null
  textPartId?: string | null
  thinkingPartId?: string | null
  thinkingStartedAt?: number | null
  text: string
  textOffset: number
  thinking: string
  thinkingOffset: number
  tools?: DimModelToolProgress[]
  retry?: DimModelRetryProgress | null
}
interface HistoryPage {
  through: number | string
  events: DimEvent[]
}
interface Notice {
  method: string
  params: Record<string, unknown>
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
const MODEL_PROGRESS_NOTIFICATION = 'session.model.progress'

const progressAttachmentRefs = new WeakMap<object, Map<string, number>>()

async function acquireProgressAttachment(
  client: Pick<DimPluginClient, 'call'>,
  dimSessionId: string
): Promise<boolean> {
  let counts = progressAttachmentRefs.get(client)
  if (!counts) {
    counts = new Map()
    progressAttachmentRefs.set(client, counts)
  }
  const existing = counts.get(dimSessionId) ?? 0
  if (existing > 0) {
    counts.set(dimSessionId, existing + 1)
    return true
  }
  try {
    await client.call('session.attach', { sessionId: dimSessionId, display: true })
    counts.set(dimSessionId, (counts.get(dimSessionId) ?? 0) + 1)
    return true
  } catch {
    // Older hosts or unit test mocks without session.attach continue using committed history only.
    return false
  }
}

async function releaseProgressAttachment(
  client: Pick<DimPluginClient, 'call'>,
  dimSessionId: string
): Promise<void> {
  const counts = progressAttachmentRefs.get(client)
  const existing = counts?.get(dimSessionId) ?? 0
  if (existing <= 0 || !counts) return
  if (existing > 1) {
    counts.set(dimSessionId, existing - 1)
    return
  }
  counts.delete(dimSessionId)
  await client.call('session.detach', { sessionId: dimSessionId }).catch(() => {})
}

function parseModelProgressTools(raw: unknown): DimModelToolProgress[] {
  if (!Array.isArray(raw)) return []
  const tools: DimModelToolProgress[] = []
  for (const item of raw) {
    if (!item || typeof item !== 'object' || Array.isArray(item)) continue
    const rec = item as Record<string, unknown>
    if (typeof rec.callId !== 'string' || !rec.callId || typeof rec.name !== 'string' || !rec.name)
      continue
    tools.push({
      callId: rec.callId,
      name: rec.name,
      arguments: typeof rec.arguments === 'string' ? rec.arguments : ''
    })
  }
  return tools
}

function parseModelProgressRetry(raw: unknown): DimModelRetryProgress | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const rec = raw as Record<string, unknown>
  const attempt = Number(rec.attempt)
  const maxAttempts = Number(rec.maxAttempts)
  const retryAtMs = Number(rec.retryAtMs)
  if (!Number.isFinite(attempt) || !Number.isFinite(maxAttempts) || !Number.isFinite(retryAtMs)) {
    return null
  }
  return {
    attempt,
    maxAttempts,
    retryAtMs,
    ...(typeof rec.kind === 'string' && rec.kind ? { kind: rec.kind } : {}),
    reason: typeof rec.reason === 'string' ? rec.reason : null
  }
}

function parseModelProgressNotice(raw: Record<string, unknown>): DimModelProgressNotice | null {
  if (typeof raw.sessionId !== 'string' || typeof raw.branchId !== 'string') return null
  if (typeof raw.text !== 'string' || typeof raw.thinking !== 'string') return null
  const textOffset = Number(raw.textOffset)
  const thinkingOffset = Number(raw.thinkingOffset)
  if (!Number.isFinite(textOffset) || !Number.isFinite(thinkingOffset)) return null
  const tools = parseModelProgressTools(raw.tools)
  const retry = parseModelProgressRetry(raw.retry)
  return {
    sessionId: raw.sessionId,
    branchId: raw.branchId,
    turnId: typeof raw.turnId === 'string' ? raw.turnId : null,
    requestId: typeof raw.requestId === 'string' ? raw.requestId : null,
    textPartId: typeof raw.textPartId === 'string' ? raw.textPartId : null,
    thinkingPartId: typeof raw.thinkingPartId === 'string' ? raw.thinkingPartId : null,
    thinkingStartedAt:
      typeof raw.thinkingStartedAt === 'number' && Number.isFinite(raw.thinkingStartedAt)
        ? raw.thinkingStartedAt
        : null,
    text: raw.text,
    textOffset,
    thinking: raw.thinking,
    thinkingOffset,
    ...(tools.length > 0 ? { tools } : {}),
    ...(retry ? { retry } : {})
  }
}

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
  private progressAttached = false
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
    through: number | string = 0,
    private readonly onProgress?: (progress: DimModelProgressNotice) => void
  ) {
    this.through = dimSequence(through)
  }

  get cursor(): string {
    return this.through.toString()
  }

  private readonly notice = (message: Notice): void => {
    if (this.stopped) return
    if (message.method === MODEL_PROGRESS_NOTIFICATION) {
      if (!this.onProgress || !message.params || typeof message.params !== 'object') return
      const parsed = parseModelProgressNotice(message.params)
      if (
        parsed &&
        parsed.sessionId === this.ref.sessionId &&
        parsed.branchId === this.ref.branchId
      ) {
        this.onProgress(parsed)
      }
      return
    }
    if (!EVENT_NOTIFICATIONS.has(message.method) && !GAP_NOTIFICATIONS.has(message.method)) return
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
      if (this.onProgress) {
        this.progressAttached = await acquireProgressAttachment(this.client, this.ref.sessionId)
      }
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
    if (this.progressAttached) {
      this.progressAttached = false
      await releaseProgressAttachment(this.client, this.ref.sessionId)
    }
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
    if (this.progressAttached) {
      this.progressAttached = false
      void releaseProgressAttachment(this.client, this.ref.sessionId)
    }
    this.failed(error)
  }
}
