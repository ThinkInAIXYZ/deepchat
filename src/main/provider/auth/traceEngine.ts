import { execFile } from 'node:child_process'
import { readFile } from 'node:fs/promises'
import { homedir } from 'node:os'
import path from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { z } from 'zod'

// Adapted from Trace Engine's own kit (Apache-2.0):
// https://github.com/YourTraceApps/trace-engine/tree/main/kit
const APP_NAME = 'DeepChat'
const OPEN_URL = 'traceengine://connect'
const DOWNLOAD_URL = 'https://www.yourtraceapp.com/engine/'
const DEVICE_GRANT = 'urn:ietf:params:oauth:grant-type:device_code'
const START_TIMEOUT_MS = 20_000
// The gateway holds each token request open for up to 10 seconds while the user decides.
const REQUEST_TIMEOUT_MS = 30_000

const DeviceCodeSchema = z.object({
  device_code: z.string().min(1),
  user_code: z.string().min(1),
  expires_in: z.number().positive(),
  interval: z.number().nonnegative().default(1)
})

const TokenSchema = z.object({
  access_token: z.string().min(1),
  base_url: z.url().refine((url) => new URL(url).hostname === '127.0.0.1')
})

export type TraceEngineConnection = { baseUrl: string; apiKey: string }

type PendingConnection = {
  port: number
  device: z.infer<typeof DeviceCodeSchema>
}

function stateDirectory(): string {
  if (process.platform === 'darwin') {
    return path.join(homedir(), 'Library', 'Application Support', 'TraceEngine')
  }
  if (process.platform === 'win32') {
    return path.join(process.env.APPDATA ?? homedir(), 'TraceEngine')
  }
  return path.join(process.env.XDG_CONFIG_HOME || path.join(homedir(), '.config'), 'TraceEngine')
}

/** Trace Engine records its port here while it is running. */
async function readPort(): Promise<number | null> {
  try {
    const raw = await readFile(path.join(stateDirectory(), 'gateway.json'), 'utf8')
    const port = Number(JSON.parse(raw).port)
    return Number.isInteger(port) && port > 0 && port < 65_536 ? port : null
  } catch {
    return null
  }
}

function openApp(): Promise<boolean> {
  const [command, args] =
    process.platform === 'darwin'
      ? ['open', [OPEN_URL]]
      : process.platform === 'win32'
        ? ['rundll32', ['url.dll,FileProtocolHandler', OPEN_URL]]
        : ['xdg-open', [OPEN_URL]]
  return new Promise((resolve) => {
    execFile(command as string, args as string[], { windowsHide: true, timeout: 10_000 }, (error) =>
      resolve(!error)
    )
  })
}

/** Asks Trace Engine on this computer for a key, once the user approves it there. */
export class TraceEngineAuth {
  private attempt: AbortController | null = null
  private pending: PendingConnection | null = null

  /** Starts a request and returns the code Trace Engine shows the user. */
  async begin(): Promise<string> {
    this.cancel()
    const attempt = new AbortController()
    this.attempt = attempt
    const port = await this.findPort(attempt.signal)
    const { status, body } = await this.post(
      port,
      '/oauth/device_authorization',
      { client_name: APP_NAME },
      attempt.signal
    )
    attempt.signal.throwIfAborted()
    const device = DeviceCodeSchema.safeParse(body)
    if (status !== 200 || !device.success) {
      throw new Error(this.describe(body, 'Trace Engine refused the request.'))
    }
    this.pending = { port, device: device.data }
    return device.data.user_code
  }

  /** Resolves with the connection once approved, or null if cancelled. */
  async waitForApproval(): Promise<TraceEngineConnection | null> {
    const { attempt, pending } = this
    if (!attempt || !pending) return null
    const { signal } = attempt
    const deadline = Date.now() + pending.device.expires_in * 1000
    let intervalMs = Math.max(1, pending.device.interval) * 1000

    try {
      while (Date.now() < deadline) {
        const { status, body } = await this.post(
          pending.port,
          '/oauth/token',
          { grant_type: DEVICE_GRANT, device_code: pending.device.device_code },
          signal
        )
        if (signal.aborted) return null
        if (status === 200) {
          const token = TokenSchema.safeParse(body)
          if (!token.success) throw new Error('Trace Engine sent an invalid response.')
          return { baseUrl: token.data.base_url, apiKey: token.data.access_token }
        }
        if (body.error === 'authorization_pending') continue
        if (body.error === 'slow_down') {
          intervalMs += 1000
          await delay(intervalMs, undefined, { signal })
          continue
        }
        if (body.error === 'access_denied') {
          throw new Error('The request was denied in Trace Engine.')
        }
        if (body.error === 'expired_token') break
        throw new Error(this.describe(body, 'Unable to connect to Trace Engine.'))
      }
      throw new Error('The request was not approved in time. Please try again.')
    } catch (error) {
      if (signal.aborted) return null
      throw error
    } finally {
      if (this.pending === pending) this.pending = null
    }
  }

  cancel(): void {
    this.attempt?.abort()
    this.attempt = null
    this.pending = null
  }

  private async findPort(signal: AbortSignal): Promise<number> {
    const running = await readPort()
    if (running) return running
    signal.throwIfAborted()
    if (await openApp()) {
      const deadline = Date.now() + START_TIMEOUT_MS
      while (Date.now() < deadline) {
        await delay(500, undefined, { signal })
        const port = await readPort()
        if (port) return port
      }
    }
    throw new Error(
      `Trace Engine is not running. Install it from ${DOWNLOAD_URL}, open it, then try again.`
    )
  }

  private async post(
    port: number,
    route: string,
    payload: Record<string, string>,
    signal: AbortSignal
  ): Promise<{ status: number; body: Record<string, unknown> }> {
    let response: Response
    try {
      response = await fetch(`http://127.0.0.1:${port}${route}`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload),
        redirect: 'error',
        signal: AbortSignal.any([signal, AbortSignal.timeout(REQUEST_TIMEOUT_MS)])
      })
    } catch (error) {
      signal.throwIfAborted()
      throw new Error('Could not reach Trace Engine. Check that it is running.', { cause: error })
    }
    const body: unknown = await response.json().catch(() => null)
    return {
      status: response.status,
      body: body && typeof body === 'object' ? (body as Record<string, unknown>) : {}
    }
  }

  private describe(body: Record<string, unknown>, fallback: string): string {
    return typeof body.error_description === 'string' ? body.error_description : fallback
  }
}
