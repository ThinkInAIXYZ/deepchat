import {
  DISCORD_REMOTE_COMMANDS,
  buildDiscordEndpointKey,
  type DiscordInboundMessage,
  type DiscordRuntimeStatusSnapshot,
  type DiscordTransportTarget,
  type RemoteDeliverySegment
} from '../../types'
import {
  deliverGeneratedImages,
  loadRemoteDeliveryState,
  runChunkedConversationDelivery,
  syncChunkedDeliverySegments
} from '../deliverySync'
import { EndpointOperationQueue } from '../endpointOperationQueue'
import { InboundMessageDeduplicator } from '../inboundDeduplicator'
import { chunkMarkdownText } from '../markdownChunks'
import { buildPendingInteractionText } from '../pendingInteractionText'
import { RemoteBindingStore, type RemoteDeliveryState } from '../../binding/store'
import type { DiscordCommandRouteResult } from './commandRouter'
import { DiscordCommandRouter } from './commandRouter'
import type { RemoteConversationExecution } from '../../conversation/runner'
import {
  DiscordClient,
  type DiscordBotIdentity,
  type DiscordSlashCommandDefinition
} from './discordClient'
import { DiscordGatewaySession, type DiscordGatewayBotUser } from './discordGatewaySession'
import { DiscordParser } from './discordParser'

const DISCORD_OUTBOUND_TEXT_LIMIT = 1_900
const DISCORD_STREAM_EDIT_INTERVAL_MS = 700
const DISCORD_INTERNAL_ERROR_REPLY = 'An internal error occurred while processing your request.'

const sleep = async (ms: number): Promise<void> => {
  await new Promise((resolve) => setTimeout(resolve, ms))
}

type DiscordRuntimeDeps = {
  client: DiscordClient
  parser: DiscordParser
  router: DiscordCommandRouter
  bindingStore: RemoteBindingStore
  logger?: {
    error: (...params: unknown[]) => void
  }
  onStatusChange?: (snapshot: DiscordRuntimeStatusSnapshot) => void
  onFatalError?: (message: string) => void
}

type DiscordRemoteDeliveryState = RemoteDeliveryState<string>

const chunkDiscordText = (text: string, limit: number = DISCORD_OUTBOUND_TEXT_LIMIT): string[] =>
  chunkMarkdownText(text.trim() || '(No text output)', limit)

const discordSlashCommands = (): DiscordSlashCommandDefinition[] => {
  const commandsWithArgs = new Set(['pair', 'new', 'use', 'model'])
  return DISCORD_REMOTE_COMMANDS.map((command) => ({
    name: command.command,
    description: command.description,
    ...(commandsWithArgs.has(command.command)
      ? {
          options: [
            {
              type: 3 as const,
              name: 'args',
              description: 'Command arguments',
              required: false
            }
          ]
        }
      : {})
  }))
}

export class DiscordRuntime {
  private runId = 0
  private started = false
  private stopRequested = false
  private readonly gateway: DiscordGatewaySession
  private statusSnapshot: DiscordRuntimeStatusSnapshot = {
    state: 'stopped',
    lastError: null,
    botUser: null
  }
  private readonly inboundDeduplicator = new InboundMessageDeduplicator()
  private readonly endpointOperations = new EndpointOperationQueue((runId) =>
    this.isCurrentRun(runId)
  )
  private applicationId: string | null = null
  private lastEditAt = 0

  constructor(private readonly deps: DiscordRuntimeDeps) {
    this.gateway = new DiscordGatewaySession({
      client: this.deps.client,
      onDispatch: async (payload) => {
        await this.acceptDispatch(payload, this.runId)
      },
      onStatusChange: (snapshot) => {
        this.handleGatewayStatusChange(snapshot)
      },
      onBotUser: (botUser) => {
        this.setBotUser(botUser)
      },
      onApplicationId: (applicationId) => {
        this.applicationId = applicationId
      },
      onFatalError: (message) => {
        this.setStatus({
          state: 'error',
          lastError: message
        })
        this.deps.onFatalError?.(message)
      }
    })
  }

  async start(): Promise<void> {
    if (this.started) {
      return
    }

    const runId = ++this.runId
    this.started = true
    this.stopRequested = false
    this.applicationId = null
    this.setStatus({
      state: 'starting',
      lastError: null
    })

    try {
      const botUser = await this.deps.client.probeBot()
      if (!this.isCurrentRun(runId)) {
        return
      }

      this.setBotUser(botUser)
      await this.gateway.start()
      if (!this.isCurrentRun(runId)) {
        return
      }

      if (!this.applicationId) {
        throw new Error('Discord application ID is missing from the READY payload.')
      }

      await this.deps.client.registerCommands(this.applicationId, discordSlashCommands())
      if (!this.isCurrentRun(runId)) {
        return
      }

      this.setStatus({
        state: 'running',
        lastError: null
      })
    } catch (error) {
      if (!this.isCurrentRun(runId)) {
        return
      }

      this.started = false
      this.setStatus({
        state: 'error',
        lastError: error instanceof Error ? error.message : String(error)
      })
      throw error
    }
  }

  async stop(): Promise<void> {
    this.stopRequested = true
    this.started = false
    this.runId += 1
    this.applicationId = null
    await this.gateway.stop()
    this.endpointOperations.clear()
    this.inboundDeduplicator.clear()
    this.setStatus({
      state: 'stopped'
    })
  }

  getStatusSnapshot(): DiscordRuntimeStatusSnapshot {
    return { ...this.statusSnapshot }
  }

  private isCurrentRun(runId: number): boolean {
    return this.runId === runId && this.started && !this.stopRequested
  }

  private async acceptDispatch(
    payload: Parameters<DiscordParser['parseDispatch']>[0],
    runId: number
  ): Promise<void> {
    if (!this.isCurrentRun(runId)) {
      return
    }

    const parsed = this.deps.parser.parseDispatch(payload, this.statusSnapshot.botUser?.id)
    if (!parsed) {
      return
    }

    if (
      this.inboundDeduplicator.remember(
        `${parsed.kind}:${parsed.chatType}:${parsed.chatId}:${parsed.messageId}`
      )
    ) {
      return
    }

    const endpointKey = buildDiscordEndpointKey(parsed.chatType, parsed.chatId)
    if (parsed.command?.name === 'stop') {
      await this.processInboundMessage(parsed, runId)
      return
    }

    this.endpointOperations.enqueue(endpointKey, runId, async () => {
      await this.processInboundMessage(parsed, runId)
    })
  }

  private async processInboundMessage(parsed: DiscordInboundMessage, runId: number): Promise<void> {
    if (!this.isCurrentRun(runId)) {
      return
    }

    try {
      const routed = await this.deps.router.handleMessage(parsed)
      if (!this.isCurrentRun(runId)) {
        return
      }

      if (parsed.kind === 'interaction') {
        await this.dispatchInteractionRouteResult(parsed, routed, runId)
        return
      }

      const target: DiscordTransportTarget = {
        chatType: parsed.chatType,
        channelId: parsed.chatId
      }

      for (const reply of routed.replies) {
        if (!this.isCurrentRun(runId)) {
          return
        }
        await this.sendChunkedText(target, reply, runId)
      }

      if (routed.conversation) {
        await this.endpointOperations.deliver(
          buildDiscordEndpointKey(target.chatType, target.channelId),
          runId,
          routed.conversation,
          { deliver: async (execution) => await this.deliverConversation(target, execution, runId) }
        )
      }
    } catch (error) {
      const diagnostics = {
        runId,
        chatId: parsed.chatId,
        chatType: parsed.chatType,
        messageId: parsed.messageId,
        eventId: parsed.eventId,
        kind: parsed.kind
      }

      if (this.deps.logger?.error) {
        this.deps.logger.error(error, diagnostics)
      } else {
        console.error('[DiscordRuntime] Failed to handle dispatch:', error, diagnostics)
      }

      if (!this.isCurrentRun(runId)) {
        return
      }

      if (parsed.kind === 'interaction') {
        await this.safeRespondToInteraction(parsed, [DISCORD_INTERNAL_ERROR_REPLY], runId)
        return
      }

      await this.deps.client
        .sendMessage(parsed.chatId, DISCORD_INTERNAL_ERROR_REPLY)
        .catch(() => undefined)
    }
  }

  private async dispatchInteractionRouteResult(
    message: DiscordInboundMessage,
    routed: DiscordCommandRouteResult,
    runId: number
  ): Promise<void> {
    if (!message.interactionId || !message.interactionToken || !message.applicationId) {
      return
    }

    await this.deps.client.deferInteractionResponse(message.interactionId, message.interactionToken)
    if (!this.isCurrentRun(runId)) {
      return
    }

    if (routed.conversation) {
      await this.safeRespondToInteraction(
        message,
        [
          'Slash commands do not support free-form prompts. Send a regular message to chat with DeepChat.'
        ],
        runId
      )
      return
    }

    const replies = routed.replies.length > 0 ? routed.replies : ['Done.']
    await this.safeRespondToInteraction(message, replies, runId)
  }

  private async sendChunkedText(
    target: DiscordTransportTarget,
    text: string,
    runId: number
  ): Promise<void> {
    for (const chunk of chunkDiscordText(text)) {
      if (!this.isCurrentRun(runId)) {
        return
      }
      await this.deps.client.sendMessage(target.channelId, chunk)
    }
  }

  private async safeRespondToInteraction(
    message: DiscordInboundMessage,
    replies: string[],
    runId: number
  ): Promise<void> {
    if (!message.applicationId || !message.interactionToken) {
      return
    }

    const [firstReply, ...restReplies] = replies.flatMap((reply) => chunkDiscordText(reply))
    await this.deps.client.editOriginalInteractionResponse(
      message.applicationId,
      message.interactionToken,
      firstReply
    )

    for (const reply of restReplies) {
      if (!this.isCurrentRun(runId)) {
        return
      }
      try {
        await this.deps.client.sendInteractionFollowup(
          message.applicationId,
          message.interactionToken,
          reply
        )
      } catch (error) {
        // The caller would replace the first reply, which has arrived, with the error.
        console.error('[DiscordRuntime] Failed to send interaction follow-up:', error)
        if (this.isCurrentRun(runId)) {
          await this.deps.client
            .sendInteractionFollowup(
              message.applicationId,
              message.interactionToken,
              DISCORD_INTERNAL_ERROR_REPLY
            )
            .catch(() => undefined)
        }
        return
      }
    }
  }

  private async deliverConversation(
    target: DiscordTransportTarget,
    execution: RemoteConversationExecution,
    runId: number
  ): Promise<void> {
    const endpointKey = buildDiscordEndpointKey(target.chatType, target.channelId)

    await runChunkedConversationDelivery({
      bindingStore: this.deps.bindingStore,
      endpointKey,
      execution,
      isCurrentRun: () => this.isCurrentRun(runId),
      loadDeliveryState: () => this.getStoredDeliveryState(endpointKey),
      syncSegments: (state, segments, isStreaming) =>
        this.syncDeliverySegments(target, endpointKey, state, segments, isStreaming),
      sendPendingInteraction: (interaction) =>
        this.sendChunkedText(target, buildPendingInteractionText(interaction), runId),
      clearStateOnPending: true,
      sendFallbackFinalText: (finalText) =>
        this.deps.client.sendMessage(target.channelId, finalText),
      sendGeneratedImages: (snapshot) => this.sendGeneratedImages(target, snapshot)
    })
  }

  private getStoredDeliveryState(endpointKey: string): DiscordRemoteDeliveryState | null {
    return loadRemoteDeliveryState(this.deps.bindingStore, endpointKey, (messageIds) =>
      messageIds.filter(
        (messageId): messageId is string =>
          typeof messageId === 'string' && messageId.trim().length > 0
      )
    )
  }

  private async sendGeneratedImages(
    target: DiscordTransportTarget,
    snapshot: Awaited<ReturnType<RemoteConversationExecution['getSnapshot']>>
  ): Promise<void> {
    await deliverGeneratedImages(
      snapshot.generatedImages,
      (asset) => this.deps.client.sendImage(target.channelId, asset.path),
      (message) => this.deps.client.sendMessage(target.channelId, message),
      (asset, error) => {
        console.warn('[DiscordRuntime] Failed to send generated image:', {
          path: asset.path,
          error
        })
      }
    )
  }

  private async syncDeliverySegments(
    target: DiscordTransportTarget,
    endpointKey: string,
    state: DiscordRemoteDeliveryState,
    segments: RemoteDeliverySegment[],
    isStreaming = false
  ): Promise<DiscordRemoteDeliveryState> {
    const runId = this.runId
    return await syncChunkedDeliverySegments({
      bindingStore: this.deps.bindingStore,
      endpointKey,
      state,
      segments,
      isStreaming,
      isStillCurrent: () => this.isCurrentRun(runId),
      chunkText: chunkDiscordText,
      sendChunk: (chunk) => this.deps.client.sendMessage(target.channelId, chunk),
      updateChunk: async (messageId, chunk) => {
        await this.throttleEdit()
        await this.deps.client.updateMessage(target.channelId, messageId, chunk)
      },
      deleteChunk: async (messageId) => {
        await this.deps.client.deleteMessage(target.channelId, messageId).catch(() => undefined)
      }
    })
  }

  private async throttleEdit(): Promise<void> {
    const now = Date.now()
    const elapsed = now - this.lastEditAt
    if (elapsed < DISCORD_STREAM_EDIT_INTERVAL_MS) {
      await sleep(DISCORD_STREAM_EDIT_INTERVAL_MS - elapsed)
    }
    this.lastEditAt = Date.now()
  }

  private setBotUser(botUser: DiscordBotIdentity | DiscordGatewayBotUser): void {
    this.setStatus({
      botUser: {
        id: botUser.id,
        username: botUser.username,
        displayName: 'displayName' in botUser ? botUser.displayName : undefined
      }
    })
  }

  private handleGatewayStatusChange(snapshot: DiscordRuntimeStatusSnapshot): void {
    if (!this.started || this.stopRequested) {
      return
    }

    this.setStatus({
      state: snapshot.state,
      lastError: snapshot.lastError
    })
  }

  private setStatus(
    patch: Partial<DiscordRuntimeStatusSnapshot> & { state?: DiscordRuntimeStatusSnapshot['state'] }
  ): void {
    this.statusSnapshot = {
      ...this.statusSnapshot,
      ...patch
    }
    this.deps.onStatusChange?.({ ...this.statusSnapshot })
  }
}
