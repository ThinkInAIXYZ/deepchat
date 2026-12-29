import {
  getSnapshotDeliverySegments,
  getFinalDeliveryText,
  appendTerminalDeliverySegment
} from '../../delivery/segments'
import {
  FEISHU_STREAMING_CARD_MAX_MS,
  FEISHU_INBOUND_DEDUP_LIMIT,
  FEISHU_INBOUND_DEDUP_TTL_MS,
  FEISHU_REMOTE_REACTION_EMOJI,
  TELEGRAM_STREAM_POLL_INTERVAL_MS,
  buildFeishuEndpointKey,
  type RemoteDeliverySegment,
  type FeishuInboundMessage,
  type FeishuOutboundAction,
  type FeishuRuntimeStatusSnapshot,
  type FeishuTransportTarget
} from '../../types'
import {
  deliverGeneratedImages,
  loadRemoteDeliveryState,
  runChunkedConversationDelivery,
  syncChunkedDeliverySegments
} from '../deliverySync'
import { EndpointOperationQueue } from '../endpointOperationQueue'
import { InboundMessageDeduplicator } from '../inboundDeduplicator'
import { buildPendingInteractionText } from '../pendingInteractionText'
import { RemoteBindingStore, type RemoteDeliveryState } from '../../binding/store'
import { FeishuCommandRouter } from './commandRouter'
import type { RemoteConversationExecution } from '../../conversation/runner'
import { buildFeishuPendingInteractionCard } from './feishuInteractionPrompt'
import { chunkFeishuText, FeishuClient, type FeishuBotIdentity } from './feishuClient'
import { optimizeMarkdownForFeishu } from './feishuMarkdown'
import { FeishuParser } from './feishuParser'

const sleep = async (ms: number): Promise<void> => {
  await new Promise((resolve) => setTimeout(resolve, ms))
}

const safeErrorMessage = (error: unknown): string =>
  error instanceof Error ? error.message : String(error)

// Feishu rejects every edit after the 20th one of a message.
const FEISHU_MESSAGE_EDIT_LIMIT = 20
const FEISHU_LIVE_EDIT_BACKOFF_MS = 1_000
const FEISHU_INTERNAL_ERROR_REPLY = 'An internal error occurred while processing your request.'
const FEISHU_INBOUND_MESSAGE_ERROR = 'Failed to handle inbound message.'
const FEISHU_REPLY_DELIVERY_ERROR = 'Failed to deliver reply to Feishu.'
const FEISHU_STREAMING_CARD_LONG_RUN_NOTICE =
  'Still working. The answer will follow in a new message.'
const FEISHU_STREAMING_CARD_FALLBACK_NOTICE =
  'Feishu CardKit streaming failed. Falling back to normal message updates. Check that the app has im:message and cardkit:card:write permissions.'

type FeishuRuntimeDeps = {
  client: FeishuClient
  parser: FeishuParser
  router: FeishuCommandRouter
  bindingStore: RemoteBindingStore
  enableStreamingCards?: boolean
  logger?: {
    error: (...params: unknown[]) => void
  }
  onStatusChange?: (snapshot: FeishuRuntimeStatusSnapshot) => void
  onFatalError?: (message: string) => void
  onDeliveryError?: (message: string) => void
}

type FeishuRemoteDeliveryState = RemoteDeliveryState<string | null>

type FeishuStreamingCardDeliveryState = {
  cardId: string
  elementId: string
  sequence: number
  lastText: string
  closed: boolean
}

export class FeishuRuntime {
  private runId = 0
  private started = false
  private stopRequested = false
  private statusSnapshot: FeishuRuntimeStatusSnapshot = {
    state: 'stopped',
    lastError: null,
    botUser: null
  }
  private readonly inboundDeduplicator = new InboundMessageDeduplicator(
    FEISHU_INBOUND_DEDUP_LIMIT,
    FEISHU_INBOUND_DEDUP_TTL_MS
  )
  private readonly endpointOperations = new EndpointOperationQueue((runId) =>
    this.isCurrentRun(runId)
  )

  constructor(private readonly deps: FeishuRuntimeDeps) {}

  async start(): Promise<void> {
    if (this.started) {
      return
    }

    const runId = ++this.runId
    this.started = true
    this.stopRequested = false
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
      await this.deps.client.startMessageStream({
        onMessage: async (event) => {
          try {
            this.acceptRawMessage(event, runId)
          } catch (error) {
            console.warn('[FeishuRuntime] Failed to enqueue event:', error)
          }
        }
      })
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
    this.deps.client.stop()
    this.endpointOperations.clear()
    this.inboundDeduplicator.clear()
    this.setStatus({
      state: 'stopped'
    })
  }

  getStatusSnapshot(): FeishuRuntimeStatusSnapshot {
    return { ...this.statusSnapshot }
  }

  private isCurrentRun(runId: number): boolean {
    return this.runId === runId && this.started && !this.stopRequested
  }

  private acceptRawMessage(event: Parameters<FeishuParser['parseEvent']>[0], runId: number): void {
    if (!this.isCurrentRun(runId)) {
      return
    }

    const parsed = this.deps.parser.parseEvent(event, this.statusSnapshot.botUser?.openId)
    if (!parsed) {
      return
    }

    const duplicateReason = this.inboundDeduplicator.remember(
      `${parsed.chatId}:${parsed.messageId}`,
      parsed.eventId
    )
    if (duplicateReason) {
      console.info('[FeishuRuntime] Dropped duplicate inbound message.', {
        reason: duplicateReason,
        chatId: parsed.chatId,
        threadId: parsed.threadId,
        messageId: parsed.messageId,
        eventId: parsed.eventId
      })
      return
    }

    const endpointKey = buildFeishuEndpointKey(parsed.chatId, parsed.threadId)
    if (parsed.command?.name === 'stop') {
      void this.processInboundMessage(parsed, runId)
      return
    }

    this.endpointOperations.enqueue(endpointKey, runId, async () => {
      await this.processInboundMessage(parsed, runId)
    })
  }

  private async processInboundMessage(parsed: FeishuInboundMessage, runId: number): Promise<void> {
    if (!this.isCurrentRun(runId)) {
      return
    }
    const message = await this.resolveMessageAttachments(parsed)

    const target: FeishuTransportTarget = {
      chatId: message.chatId,
      threadId: message.threadId,
      replyToMessageId: message.messageId
    }

    try {
      const routed = await this.deps.router.handleMessage(message)
      if (!this.isCurrentRun(runId)) {
        return
      }

      for (const reply of routed.replies) {
        if (!this.isCurrentRun(runId)) {
          return
        }
        await this.deps.client.sendMarkdown(target, optimizeMarkdownForFeishu(reply))
      }

      if (routed.outboundActions?.length) {
        await this.dispatchOutboundActions(target, routed.outboundActions, runId)
      }

      if (routed.conversation) {
        let reactionId: string | null = null
        try {
          reactionId = await this.setThinkingReaction(message.messageId)
        } catch (error) {
          console.warn('[FeishuRuntime] Failed to set thinking reaction:', error)
        }

        try {
          await this.endpointOperations.deliver(
            buildFeishuEndpointKey(target.chatId, target.threadId),
            runId,
            routed.conversation,
            {
              deliver: async (execution) => await this.deliverConversation(target, execution, runId)
            }
          )
        } finally {
          if (reactionId) {
            try {
              await this.clearThinkingReaction(message.messageId, reactionId)
            } catch (error) {
              console.warn('[FeishuRuntime] Failed to clear thinking reaction:', error)
            }
          }
        }
      }

      if (this.isCurrentRun(runId) && this.statusSnapshot.lastError) {
        this.setStatus({ lastError: null })
      }
    } catch (error) {
      const diagnostics = {
        runId,
        target,
        chatId: message.chatId,
        threadId: message.threadId,
        messageId: message.messageId,
        eventId: message.eventId
      }

      console.warn('[FeishuRuntime] Failed to handle event:', {
        ...diagnostics,
        error
      })
      if (this.deps.logger?.error) {
        this.deps.logger.error(error, diagnostics)
      } else {
        console.error('[FeishuRuntime] Failed to handle event:', error, diagnostics)
      }

      if (!this.isCurrentRun(runId)) {
        return
      }

      this.setStatus({ lastError: FEISHU_INBOUND_MESSAGE_ERROR })

      try {
        if (!this.isCurrentRun(runId)) {
          return
        }
        await this.deps.client.sendText(target, FEISHU_INTERNAL_ERROR_REPLY)
      } catch (sendError) {
        console.warn('[FeishuRuntime] Failed to send error reply:', {
          chatId: parsed.chatId,
          threadId: parsed.threadId,
          messageId: message.messageId,
          eventId: message.eventId,
          error: sendError
        })
        if (this.isCurrentRun(runId)) {
          const deliveryError = FEISHU_REPLY_DELIVERY_ERROR
          this.setStatus({
            lastError: deliveryError
          })
          this.deps.onDeliveryError?.(deliveryError)
        }
      }
    }
  }

  private async resolveMessageAttachments(
    message: FeishuInboundMessage
  ): Promise<FeishuInboundMessage> {
    if ((message.attachments ?? []).length === 0) {
      return message
    }

    const attachments = await Promise.all(
      (message.attachments ?? []).map(async (attachment) => {
        if (!attachment.resourceKey || attachment.data) {
          return attachment
        }

        try {
          const downloaded = await this.deps.client.downloadMessageResource({
            messageId: message.messageId,
            fileKey: attachment.resourceKey,
            type: attachment.resourceType === 'image' ? 'image' : 'file'
          })
          return {
            ...attachment,
            data: downloaded.data,
            mediaType: downloaded.mediaType?.trim() || attachment.mediaType
          }
        } catch (error) {
          console.warn('[FeishuRuntime] Failed to download Feishu message resource:', {
            messageId: message.messageId,
            filename: attachment.filename,
            error
          })
          return {
            ...attachment,
            failedDownload: true,
            errorMessage: 'Failed to load attachment'
          }
        }
      })
    )

    return {
      ...message,
      attachments,
      allAttachmentsFailed:
        attachments.length > 0 && attachments.every((attachment) => attachment.failedDownload)
    }
  }

  private async deliverConversation(
    target: FeishuTransportTarget,
    execution: RemoteConversationExecution,
    runId: number
  ): Promise<void> {
    const endpointKey = buildFeishuEndpointKey(target.chatId, target.threadId)

    if (this.deps.enableStreamingCards) {
      const streamed = await this.deliverConversationWithStreamingCard(
        target,
        execution,
        runId,
        endpointKey
      )
      if (streamed) {
        return
      }
    }

    await runChunkedConversationDelivery({
      bindingStore: this.deps.bindingStore,
      endpointKey,
      execution,
      isCurrentRun: () => this.isCurrentRun(runId),
      loadDeliveryState: () => this.getStoredDeliveryState(endpointKey),
      syncSegments: (state, segments, isStreaming) =>
        this.syncDeliverySegments(target, endpointKey, state, segments, isStreaming),
      sendPendingInteraction: (interaction) =>
        this.dispatchOutboundActions(
          target,
          [
            {
              type: 'sendCard',
              card: buildFeishuPendingInteractionCard(interaction),
              fallbackText: buildPendingInteractionText(interaction)
            }
          ],
          runId
        ),
      sendFallbackFinalText: (finalText) =>
        this.deps.client.sendMarkdown(target, optimizeMarkdownForFeishu(finalText)),
      sendGeneratedImages: (snapshot) => this.sendGeneratedImages(target, snapshot)
    })
  }

  private async deliverConversationWithStreamingCard(
    target: FeishuTransportTarget,
    execution: RemoteConversationExecution,
    runId: number,
    endpointKey: string
  ): Promise<boolean> {
    const startedAt = Date.now()
    let cardState: FeishuStreamingCardDeliveryState | null = null
    let answerAfterCard: Awaited<ReturnType<RemoteConversationExecution['getSnapshot']>> | null =
      null
    const closeAndFinish = async (): Promise<boolean> => {
      try {
        cardState = await this.closeStreamingCardIfNeeded(cardState)
      } catch (error) {
        console.warn('[FeishuRuntime] Failed to close streaming card before exit:', {
          cardId: cardState?.cardId,
          error: safeErrorMessage(error)
        })
      }
      return true
    }

    try {
      while (this.isCurrentRun(runId)) {
        const snapshot = await execution.getSnapshot()
        if (!this.isCurrentRun(runId)) {
          return await closeAndFinish()
        }

        const sourceMessageId = snapshot.messageId ?? execution.eventId ?? null
        let deliverySegments = getSnapshotDeliverySegments(snapshot, sourceMessageId)

        if (snapshot.completed) {
          if (snapshot.pendingInteraction) {
            const pendingText = this.buildStreamingCardText(deliverySegments)
            if (pendingText && !cardState?.closed) {
              cardState = await this.syncStreamingCardText(target, cardState, pendingText)
            }
            cardState = await this.closeStreamingCardIfNeeded(cardState)
            await this.dispatchOutboundActions(
              target,
              [
                {
                  type: 'sendCard',
                  card: buildFeishuPendingInteractionCard(snapshot.pendingInteraction),
                  fallbackText: buildPendingInteractionText(snapshot.pendingInteraction)
                }
              ],
              runId
            )
            this.deps.bindingStore.clearRemoteDeliveryState(endpointKey)
            return true
          }

          if (cardState?.closed) {
            answerAfterCard = snapshot
            break
          }

          const finalText = getFinalDeliveryText(snapshot)
          deliverySegments = appendTerminalDeliverySegment(
            deliverySegments,
            sourceMessageId,
            finalText
          )
          const completedText = this.buildStreamingCardText(deliverySegments) || finalText.trim()
          if (completedText) {
            cardState = await this.syncStreamingCardText(target, cardState, completedText)
          }
          cardState = await this.closeStreamingCardIfNeeded(cardState)
          this.deps.bindingStore.clearRemoteDeliveryState(endpointKey)
          await this.sendGeneratedImages(target, snapshot)
          return true
        }

        if (!cardState?.closed) {
          if (Date.now() - startedAt >= FEISHU_STREAMING_CARD_MAX_MS) {
            const streamedText = this.buildStreamingCardText(deliverySegments)
            cardState = await this.syncStreamingCardText(
              target,
              cardState,
              [streamedText, FEISHU_STREAMING_CARD_LONG_RUN_NOTICE].filter(Boolean).join('\n\n')
            )
            cardState = await this.closeStreamingCardIfNeeded(cardState)
          } else {
            const streamingText = this.buildStreamingCardText(deliverySegments, snapshot.statusText)
            if (streamingText) {
              cardState = await this.syncStreamingCardText(target, cardState, streamingText)
            }
          }
        }

        await sleep(TELEGRAM_STREAM_POLL_INTERVAL_MS)
      }

      if (!answerAfterCard) {
        return await closeAndFinish()
      }
    } catch (error) {
      console.warn('[FeishuRuntime] Streaming card delivery failed, falling back to markdown:', {
        chatId: target.chatId,
        threadId: target.threadId,
        replyToMessageId: target.replyToMessageId,
        error: safeErrorMessage(error)
      })
      if (this.isCurrentRun(runId)) {
        try {
          await this.deps.client.sendText(target, FEISHU_STREAMING_CARD_FALLBACK_NOTICE)
        } catch (noticeError) {
          console.warn('[FeishuRuntime] Failed to send streaming card fallback notice:', {
            chatId: target.chatId,
            threadId: target.threadId,
            replyToMessageId: target.replyToMessageId,
            error: safeErrorMessage(noticeError)
          })
        }
      }
      return false
    }

    // Outside the fallback, which would send the parts that already arrived again.
    await this.sendAnswerInParts(target, getFinalDeliveryText(answerAfterCard), runId)
    if (!this.isCurrentRun(runId)) {
      return true
    }
    this.deps.bindingStore.clearRemoteDeliveryState(endpointKey)
    await this.sendGeneratedImages(target, answerAfterCard)
    return true
  }

  // A part that does not arrive must not take the rest of the answer with it.
  private async sendAnswerInParts(
    target: FeishuTransportTarget,
    text: string,
    runId: number
  ): Promise<void> {
    if (!text.trim()) {
      return
    }

    const parts = chunkFeishuText(optimizeMarkdownForFeishu(text))
    const missing: number[] = []
    for (const [index, part] of parts.entries()) {
      let messageId: string | null = null
      for (let attempt = 1; attempt <= 2; attempt += 1) {
        if (!this.isCurrentRun(runId)) {
          return
        }
        try {
          messageId = await this.deps.client.sendMarkdown(target, part)
          break
        } catch (error) {
          console.warn('[FeishuRuntime] Failed to send part of an answer:', {
            part: index + 1,
            attempt,
            error: safeErrorMessage(error)
          })
        }
      }
      if (!messageId) {
        missing.push(index + 1)
      }
    }

    if (missing.length === 0 || !this.isCurrentRun(runId)) {
      return
    }
    try {
      await this.deps.client.sendText(
        target,
        `Part ${missing.join(', ')} of ${parts.length} of this answer may be missing here. The full answer is in DeepChat.`
      )
    } catch (error) {
      console.warn('[FeishuRuntime] Failed to report missing parts of an answer:', {
        error: safeErrorMessage(error)
      })
    }
  }

  private buildStreamingCardText(segments: RemoteDeliverySegment[], statusText?: string): string {
    const status = statusText?.trim() ?? ''
    const processText = segments
      .filter((segment) => segment.kind === 'process')
      .map((segment) => segment.text.trim())
      .filter(Boolean)
      .join('\n\n')
    const answerText = segments
      .filter((segment) => segment.kind !== 'process')
      .map((segment) => segment.text.trim())
      .filter(Boolean)
      .join('\n\n')

    return [
      status ? `**Status**\n${status}` : '',
      processText ? `**Process**\n${processText}` : '',
      answerText ? `**Answer**\n${answerText}` : ''
    ]
      .filter(Boolean)
      .join('\n\n')
      .trim()
  }

  private async syncStreamingCardText(
    target: FeishuTransportTarget,
    state: FeishuStreamingCardDeliveryState | null,
    text: string
  ): Promise<FeishuStreamingCardDeliveryState> {
    const normalized = optimizeMarkdownForFeishu(text.trim())
    if (!normalized) {
      if (state) {
        return state
      }
      throw new Error('Feishu streaming card content is empty.')
    }

    const nextState = state ?? (await this.createStreamingCardState(target))
    if (nextState.lastText === normalized) {
      return nextState
    }

    const sequence = nextState.sequence + 1
    try {
      await this.deps.client.updateStreamingCardContent({
        cardId: nextState.cardId,
        elementId: nextState.elementId,
        content: normalized,
        sequence
      })
    } catch (error) {
      await this.closeStreamingCardAfterFailure(nextState, sequence + 1)
      throw error
    }

    return {
      ...nextState,
      sequence,
      lastText: normalized
    }
  }

  private async createStreamingCardState(
    target: FeishuTransportTarget
  ): Promise<FeishuStreamingCardDeliveryState> {
    const card = await this.deps.client.createStreamingCard('')
    const state: FeishuStreamingCardDeliveryState = {
      cardId: card.cardId,
      elementId: card.elementId,
      sequence: 0,
      lastText: '',
      closed: false
    }

    try {
      await this.deps.client.sendCardEntity(target, card.cardId)
    } catch (error) {
      await this.closeStreamingCardAfterFailure(state, state.sequence + 1)
      throw error
    }

    return state
  }

  private async closeStreamingCardIfNeeded(
    state: FeishuStreamingCardDeliveryState | null
  ): Promise<FeishuStreamingCardDeliveryState | null> {
    if (!state || state.closed) {
      return state
    }

    const sequence = state.sequence + 1
    await this.deps.client.closeStreamingCard(state.cardId, sequence)
    return {
      ...state,
      sequence,
      closed: true
    }
  }

  private async closeStreamingCardAfterFailure(
    state: FeishuStreamingCardDeliveryState,
    sequence: number
  ): Promise<void> {
    if (state.closed) {
      return
    }

    try {
      await this.deps.client.closeStreamingCard(state.cardId, sequence)
    } catch (error) {
      console.warn('[FeishuRuntime] Failed to close streaming card after failure:', {
        cardId: state.cardId,
        error: safeErrorMessage(error)
      })
    }
  }

  private getStoredDeliveryState(endpointKey: string): FeishuRemoteDeliveryState | null {
    return loadRemoteDeliveryState(
      this.deps.bindingStore,
      endpointKey,
      (messageIds) =>
        messageIds.filter(
          (messageId): messageId is string | null =>
            typeof messageId === 'string' || messageId === null
        ),
      true
    )
  }

  private async sendGeneratedImages(
    target: FeishuTransportTarget,
    snapshot: Awaited<ReturnType<RemoteConversationExecution['getSnapshot']>>
  ): Promise<void> {
    await deliverGeneratedImages(
      snapshot.generatedImages,
      (asset) => this.deps.client.sendImage(target, asset.path),
      (message) => this.deps.client.sendText(target, message),
      (asset, error) => {
        console.warn('[FeishuRuntime] Failed to send generated image:', {
          path: asset.path,
          error
        })
      }
    )
  }

  private async syncDeliverySegments(
    target: FeishuTransportTarget,
    endpointKey: string,
    state: FeishuRemoteDeliveryState,
    segments: RemoteDeliverySegment[],
    isStreaming = false
  ): Promise<FeishuRemoteDeliveryState> {
    const runId = this.runId
    return await syncChunkedDeliverySegments({
      bindingStore: this.deps.bindingStore,
      endpointKey,
      state,
      segments,
      isStreaming,
      isStillCurrent: () => this.isCurrentRun(runId),
      chunkText: (text) => chunkFeishuText(optimizeMarkdownForFeishu(text)),
      sendChunk: async (chunk) => (await this.deps.client.sendMarkdown(target, chunk)) ?? null,
      updateChunk: (messageId, chunk) => this.deps.client.updateMarkdown(messageId, chunk),
      keepEmptyMessageId: true,
      persistEachWrite: true,
      maxEditsPerMessage: FEISHU_MESSAGE_EDIT_LIMIT,
      canEditLive: (edits) => this.canEditLive(edits)
    })
  }

  // Live edits get further apart and leave the last one for the finished text.
  private canEditLive(edits: { count: number; editedAt: number }): boolean {
    return (
      edits.count < FEISHU_MESSAGE_EDIT_LIMIT - 1 &&
      Date.now() - edits.editedAt >= edits.count * FEISHU_LIVE_EDIT_BACKOFF_MS
    )
  }

  private setBotUser(botUser: FeishuBotIdentity): void {
    this.setStatus({
      botUser: {
        openId: botUser.openId,
        name: botUser.name
      }
    })
  }

  private async dispatchOutboundActions(
    target: FeishuTransportTarget,
    actions: FeishuOutboundAction[],
    runId: number
  ): Promise<void> {
    for (const action of actions) {
      if (!this.isCurrentRun(runId)) {
        return
      }

      if (action.type === 'sendText') {
        await this.deps.client.sendMarkdown(target, optimizeMarkdownForFeishu(action.text))
        continue
      }

      try {
        await this.deps.client.sendCard(target, action.card)
      } catch (error) {
        console.warn(
          '[FeishuRuntime] Failed to send interactive card, falling back to text:',
          safeErrorMessage(error)
        )
        await this.deps.client.sendMarkdown(target, optimizeMarkdownForFeishu(action.fallbackText))
      }
    }
  }

  private async setThinkingReaction(messageId: string): Promise<string> {
    return await this.deps.client.addReaction(messageId, FEISHU_REMOTE_REACTION_EMOJI)
  }

  private async clearThinkingReaction(messageId: string, reactionId: string): Promise<void> {
    await this.deps.client.removeReaction(messageId, reactionId)
  }

  private setStatus(
    patch: Partial<FeishuRuntimeStatusSnapshot> & {
      state?: FeishuRuntimeStatusSnapshot['state']
    }
  ): void {
    this.statusSnapshot = {
      ...this.statusSnapshot,
      ...patch
    }
    this.deps.onStatusChange?.(this.getStatusSnapshot())

    if (patch.state === 'error' && patch.lastError) {
      this.deps.onFatalError?.(patch.lastError)
    }
  }
}
