import {
  WebSocketGatewaySession,
  isFatalGatewayStatus,
  type GatewayPayload,
  type GatewayStatusPatch
} from '../websocketGatewaySession'
import type { QQBotRuntimeStatusSnapshot } from '../../types'
import { QQBOT_GROUP_AND_C2C_INTENT } from '../../types'
import { QQBotApiRequestError, QQBotClient } from './qqbotClient'

type QQBotReadyPayload = {
  user?: {
    id?: string | number
    username?: string
  }
}

export interface QQBotGatewayBotUser {
  id: string
  username?: string
}

type QQBotGatewaySessionDeps = {
  client: QQBotClient
  onDispatch: (payload: GatewayPayload) => Promise<void> | void
  onStatusChange?: (snapshot: QQBotRuntimeStatusSnapshot) => void
  onBotUser?: (botUser: QQBotGatewayBotUser) => void
  onFatalError?: (message: string) => void
}

export class QQBotGatewaySession extends WebSocketGatewaySession {
  protected readonly gatewayLabel = 'QQBot'

  constructor(private readonly deps: QQBotGatewaySessionDeps) {
    super()
  }

  protected override getGatewayUrl(): Promise<string> {
    return this.deps.client.getGatewayUrl()
  }

  protected override async buildIdentifyData(): Promise<unknown> {
    const accessToken = await this.deps.client.getAccessToken()
    return {
      token: `QQBot ${accessToken}`,
      intents: QQBOT_GROUP_AND_C2C_INTENT,
      shard: [0, 1],
      properties: {
        $os: process.platform,
        $browser: 'deepchat',
        $device: 'deepchat'
      }
    }
  }

  protected override async buildResumeData(sessionId: string, seq: number): Promise<unknown> {
    const accessToken = await this.deps.client.getAccessToken()
    return {
      token: `QQBot ${accessToken}`,
      session_id: sessionId,
      seq
    }
  }

  protected override handleReadyData(data: unknown): void {
    const ready = (data ?? {}) as QQBotReadyPayload
    const botUserId = ready.user?.id === undefined ? '' : String(ready.user.id).trim()
    if (botUserId) {
      this.deps.onBotUser?.({
        id: botUserId,
        username: ready.user?.username?.trim() || undefined
      })
    }
  }

  protected override handleDispatch(payload: GatewayPayload): Promise<void> | void {
    return this.deps.onDispatch(payload)
  }

  protected override isFatalError(error: unknown): boolean {
    return error instanceof QQBotApiRequestError && isFatalGatewayStatus(error.status)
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
