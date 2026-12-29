import {
  WebSocketGatewaySession,
  isFatalGatewayStatus,
  type GatewayPayload,
  type GatewayStatusPatch
} from '../websocketGatewaySession'
import type { DiscordRuntimeStatusSnapshot } from '../../types'
import { DiscordApiRequestError, DiscordClient } from './discordClient'

type DiscordReadyPayload = {
  application?: {
    id?: string | number
  }
  user?: {
    id?: string | number
    username?: string
    global_name?: string | null
  }
}

export interface DiscordGatewayBotUser {
  id: string
  username?: string
  displayName?: string
}

type DiscordGatewaySessionDeps = {
  client: DiscordClient
  onDispatch: (payload: GatewayPayload) => Promise<void> | void
  onStatusChange?: (snapshot: DiscordRuntimeStatusSnapshot) => void
  onBotUser?: (botUser: DiscordGatewayBotUser) => void
  onApplicationId?: (applicationId: string) => void
  onFatalError?: (message: string) => void
}

const DISCORD_GATEWAY_INTENTS = (1 << 0) | (1 << 9) | (1 << 10) | (1 << 12) | (1 << 15)

export class DiscordGatewaySession extends WebSocketGatewaySession {
  protected readonly gatewayLabel = 'Discord'
  protected override readonly enforceHeartbeatAck = true

  constructor(private readonly deps: DiscordGatewaySessionDeps) {
    super()
  }

  protected override formatGatewayUrl(url: string): string {
    return url.includes('?') ? url : `${url}?v=10&encoding=json`
  }

  protected override getStopBeforeConnectError(): Error {
    return new Error('Discord gateway session stopped before connection.')
  }

  protected override getGatewayUrl(): Promise<string> {
    return this.deps.client.getGatewayUrl()
  }

  protected override buildIdentifyData(): unknown {
    return {
      token: this.deps.client.getBotToken(),
      intents: DISCORD_GATEWAY_INTENTS,
      properties: {
        os: process.platform,
        browser: 'deepchat',
        device: 'deepchat'
      }
    }
  }

  protected override buildResumeData(sessionId: string, seq: number): unknown {
    return {
      token: this.deps.client.getBotToken(),
      session_id: sessionId,
      seq
    }
  }

  protected override handleReadyData(data: unknown): void {
    const ready = (data ?? {}) as DiscordReadyPayload
    const botUserId = ready.user?.id === undefined ? '' : String(ready.user.id).trim()
    if (botUserId) {
      this.deps.onBotUser?.({
        id: botUserId,
        username: ready.user?.username?.trim() || undefined,
        displayName: ready.user?.global_name?.trim() || undefined
      })
    }

    const applicationId =
      ready.application?.id === undefined ? '' : String(ready.application.id).trim()
    if (applicationId) {
      this.deps.onApplicationId?.(applicationId)
    }
  }

  protected override handleDispatch(payload: GatewayPayload): Promise<void> | void {
    return this.deps.onDispatch(payload)
  }

  protected override isFatalError(error: unknown): boolean {
    return error instanceof DiscordApiRequestError && isFatalGatewayStatus(error.status)
  }

  protected override emitStatus(patch: GatewayStatusPatch): void {
    this.deps.onStatusChange?.({
      state: patch.state,
      lastError: patch.lastError ?? null,
      botUser: null
    })
  }

  protected override emitFatalError(message: string): void {
    this.deps.onFatalError?.(message)
  }
}
