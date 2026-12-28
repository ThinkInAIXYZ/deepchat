import { WebSocket } from 'undici'
import { ReconnectDelay } from './reconnectDelay'

export type GatewayPayload = {
  op: number
  s?: number | null
  t?: string | null
  d?: unknown
}

export type GatewayStatusPatch = {
  state: 'stopped' | 'starting' | 'running' | 'backoff' | 'error'
  lastError?: string | null
}

const HEARTBEAT_OP = 1
const IDENTIFY_OP = 2
const RESUME_OP = 6
const RECONNECT_OP = 7
const INVALID_SESSION_OP = 9
const HELLO_OP = 10
const HEARTBEAT_ACK_OP = 11
const RECONNECT_BACKOFF_MS = [1_000, 2_000, 5_000, 10_000, 20_000] as const

const parseGatewayMessage = (input: string): GatewayPayload => {
  const payload = JSON.parse(input) as GatewayPayload
  return {
    op: Number(payload.op ?? 0),
    s: typeof payload.s === 'number' ? payload.s : null,
    t: typeof payload.t === 'string' ? payload.t : null,
    d: payload.d
  }
}

const parseWebSocketData = async (data: string | ArrayBuffer | Blob | Buffer): Promise<string> => {
  if (typeof data === 'string') {
    return data
  }

  if (typeof Buffer !== 'undefined' && Buffer.isBuffer(data)) {
    return data.toString('utf8')
  }

  if (data instanceof ArrayBuffer) {
    return Buffer.from(data).toString('utf8')
  }

  if (typeof (data as Blob).text === 'function') {
    return await (data as Blob).text()
  }

  if (typeof (data as Blob).arrayBuffer === 'function') {
    return Buffer.from(await (data as Blob).arrayBuffer()).toString('utf8')
  }

  return ''
}

const isAbortError = (error: unknown): boolean =>
  error instanceof Error && error.name === 'AbortError'

export const isFatalGatewayStatus = (status: number): boolean =>
  status >= 400 && status < 500 && status !== 429

export abstract class WebSocketGatewaySession {
  protected runPromise: Promise<void> | null = null
  protected firstConnectedPromise: Promise<void> | null = null
  protected resolveFirstConnected: (() => void) | null = null
  protected rejectFirstConnected: ((reason?: unknown) => void) | null = null
  protected firstConnectedSettled = false
  protected stopRequested = false
  protected ws: WebSocket | null = null
  protected heartbeatTimer: ReturnType<typeof setInterval> | null = null
  protected readonly reconnectDelay = new ReconnectDelay()
  protected awaitingHeartbeatAck = false
  protected sessionId: string | null = null
  protected seq: number | null = null
  protected resumeGatewayUrl: string | null = null
  protected startedOnce = false

  protected abstract readonly gatewayLabel: string
  protected readonly enforceHeartbeatAck: boolean = false

  protected abstract getGatewayUrl(): Promise<string>
  protected abstract buildIdentifyData(): Promise<unknown> | unknown
  protected abstract buildResumeData(sessionId: string, seq: number): Promise<unknown> | unknown
  protected abstract handleReadyData(data: unknown): void
  protected abstract handleDispatch(payload: GatewayPayload): Promise<void> | void
  protected abstract isFatalError(error: unknown): boolean
  protected abstract emitStatus(patch: GatewayStatusPatch): void
  protected abstract emitFatalError(message: string): void

  protected formatGatewayUrl(url: string): string {
    return url
  }

  protected getStopBeforeConnectError(): Error | null {
    return null
  }

  async start(signal?: AbortSignal): Promise<void> {
    if (signal?.aborted) {
      throw new DOMException('Aborted', 'AbortError')
    }

    if (this.runPromise) {
      if (this.firstConnectedPromise) {
        return await this.firstConnectedPromise
      }
      return
    }

    this.stopRequested = false
    this.firstConnectedSettled = false
    this.firstConnectedPromise = new Promise<void>((resolve, reject) => {
      this.resolveFirstConnected = resolve
      this.rejectFirstConnected = reject
    })

    this.runPromise = this.run(signal)
      .catch((error) => {
        this.rejectPendingFirstConnected(error)
      })
      .finally(() => {
        this.cleanupHeartbeat()
        this.reconnectDelay.cancel = null
        this.ws = null
        this.runPromise = null
        this.firstConnectedPromise = null
        this.resolveFirstConnected = null
        this.rejectFirstConnected = null
      })

    return await this.firstConnectedPromise
  }

  async stop(): Promise<void> {
    this.stopRequested = true
    this.cleanupHeartbeat()
    const stopError = this.getStopBeforeConnectError()
    if (stopError) {
      this.rejectPendingFirstConnected(stopError)
    }
    this.reconnectDelay.cancel?.()
    this.ws?.close()
    this.ws = null
    await this.runPromise
  }

  private async run(signal?: AbortSignal): Promise<void> {
    let attempt = 0

    while (!this.stopRequested && !signal?.aborted) {
      try {
        await this.connectOnce(signal)
        attempt = 0
      } catch (error) {
        if (this.stopRequested || signal?.aborted || isAbortError(error)) {
          this.rejectPendingFirstConnected(new DOMException('Aborted', 'AbortError'))
          return
        }

        const lastError = error instanceof Error ? error.message : String(error)
        if (this.isFatalError(error)) {
          this.emitStatus({
            state: 'error',
            lastError
          })
          this.rejectPendingFirstConnected(error)
          this.emitFatalError(lastError)
          return
        }

        if (!this.startedOnce) {
          this.emitStatus({
            state: 'error',
            lastError
          })
          this.rejectPendingFirstConnected(error)
          throw error
        }

        const delayMs =
          RECONNECT_BACKOFF_MS[Math.min(attempt, RECONNECT_BACKOFF_MS.length - 1)] ?? 30_000
        attempt += 1
        this.emitStatus({
          state: 'backoff',
          lastError
        })
        await this.reconnectDelay.wait(delayMs, this.stopRequested, signal)
      }
    }

    this.rejectPendingFirstConnected(new DOMException('Aborted', 'AbortError'))
  }

  protected async connectOnce(signal?: AbortSignal): Promise<void> {
    const gatewayUrl = this.formatGatewayUrl(
      this.resumeGatewayUrl?.trim() || (await this.getGatewayUrl())
    )
    const ws = new WebSocket(gatewayUrl)
    this.ws = ws

    await new Promise<void>((resolve, reject) => {
      let connected = false
      let finished = false
      let reconnectRequested = false
      let invalidSession = false

      const closeSocket = () => {
        if (this.ws === ws) {
          this.ws = null
        }

        try {
          const terminable = ws as WebSocket & {
            terminate?: () => void
          }
          if (typeof terminable.terminate === 'function') {
            terminable.terminate()
            return
          }
        } catch {}

        try {
          ws.close()
        } catch {}
      }

      const handleAbort = () => {
        settleReject(new DOMException('Aborted', 'AbortError'))
      }

      const cleanup = () => {
        if (finished) {
          return
        }

        finished = true
        this.cleanupHeartbeat()
        ws.removeEventListener('open', handleOpen)
        ws.removeEventListener('message', handleMessage)
        ws.removeEventListener('error', handleError)
        ws.removeEventListener('close', handleClose)
        signal?.removeEventListener('abort', handleAbort)
      }

      const settleResolve = () => {
        cleanup()
        resolve()
      }

      const settleReject = (error: unknown) => {
        cleanup()
        closeSocket()
        reject(error)
      }

      const ensureConnected = () => {
        if (connected) {
          return
        }

        connected = true
        this.startedOnce = true
        this.emitStatus({
          state: 'running',
          lastError: null
        })
        this.resolvePendingFirstConnected()
      }

      const sendPayload = (payload: unknown) => {
        ws.send(JSON.stringify(payload))
      }

      const sendHeartbeat = () => {
        if (this.enforceHeartbeatAck && this.awaitingHeartbeatAck) {
          ws.close()
          return
        }

        if (this.enforceHeartbeatAck) {
          this.awaitingHeartbeatAck = true
        }

        sendPayload({
          op: HEARTBEAT_OP,
          d: this.seq
        })
      }

      const handleOpen = () => {
        this.emitStatus({
          state: this.startedOnce ? 'backoff' : 'starting',
          lastError: null
        })
      }

      const handleMessage = (event: Event) => {
        void (async () => {
          try {
            const raw = await parseWebSocketData((event as MessageEvent).data)
            const payload = parseGatewayMessage(raw)

            if (typeof payload.s === 'number') {
              this.seq = payload.s
            }

            if (payload.op === HELLO_OP) {
              const heartbeatInterval = Number(
                (payload.d as { heartbeat_interval?: number } | undefined)?.heartbeat_interval ?? 0
              )
              this.cleanupHeartbeat()
              if (heartbeatInterval > 0) {
                this.heartbeatTimer = setInterval(() => {
                  try {
                    sendHeartbeat()
                  } catch {}
                }, heartbeatInterval)
              }

              if (this.sessionId && this.seq !== null) {
                sendPayload({
                  op: RESUME_OP,
                  d: await this.buildResumeData(this.sessionId, this.seq)
                })
              } else {
                sendPayload({
                  op: IDENTIFY_OP,
                  d: await this.buildIdentifyData()
                })
              }
              return
            }

            if (payload.op === HEARTBEAT_ACK_OP) {
              this.awaitingHeartbeatAck = false
              return
            }

            if (payload.op === RECONNECT_OP) {
              reconnectRequested = true
              ws.close()
              return
            }

            if (payload.op === INVALID_SESSION_OP) {
              invalidSession = true
              this.sessionId = null
              this.seq = null
              this.resumeGatewayUrl = null
              ws.close()
              return
            }

            if (payload.op !== 0) {
              return
            }

            if (payload.t === 'READY') {
              const ready = (payload.d ?? {}) as {
                session_id?: string
                resume_gateway_url?: string
              }
              this.sessionId = ready.session_id?.trim() || null
              this.resumeGatewayUrl = ready.resume_gateway_url?.trim() || gatewayUrl
              this.handleReadyData(payload.d)
              ensureConnected()
              return
            }

            if (payload.t === 'RESUMED') {
              ensureConnected()
              return
            }

            ensureConnected()
            await this.handleDispatch(payload)
          } catch (error) {
            settleReject(error)
          }
        })()
      }

      const handleError = () => {
        settleReject(new Error(`${this.gatewayLabel} gateway transport error.`))
      }

      const handleClose = () => {
        if (this.stopRequested || signal?.aborted) {
          settleResolve()
          return
        }

        if (invalidSession) {
          settleReject(new Error(`${this.gatewayLabel} gateway session became invalid.`))
          return
        }

        if (reconnectRequested || connected) {
          settleReject(new Error(`${this.gatewayLabel} gateway connection closed.`))
          return
        }

        settleReject(new Error(`${this.gatewayLabel} gateway connection closed before READY.`))
      }

      ws.addEventListener('open', handleOpen)
      ws.addEventListener('message', handleMessage)
      ws.addEventListener('error', handleError)
      ws.addEventListener('close', handleClose)

      signal?.addEventListener('abort', handleAbort, { once: true })
    })
  }

  private resolvePendingFirstConnected(): void {
    if (this.firstConnectedSettled) {
      return
    }

    this.firstConnectedSettled = true
    this.resolveFirstConnected?.()
  }

  private rejectPendingFirstConnected(reason?: unknown): void {
    if (this.firstConnectedSettled) {
      return
    }

    this.firstConnectedSettled = true
    this.rejectFirstConnected?.(reason)
  }

  private cleanupHeartbeat(): void {
    if (this.heartbeatTimer) {
      clearInterval(this.heartbeatTimer)
      this.heartbeatTimer = null
    }
    this.awaitingHeartbeatAck = false
  }
}
