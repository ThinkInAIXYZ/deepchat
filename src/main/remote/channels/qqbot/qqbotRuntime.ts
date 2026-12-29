import { getSnapshotDeliverySegments } from '../../delivery/segments'
import {
  QQBOT_REPLY_DEADLINE_MS,
  QQBOT_REPLY_WINDOW_MS,
  TELEGRAM_STREAM_POLL_INTERVAL_MS,
  buildQQBotEndpointKey,
  type RemoteDeliverySegment,
  type QQBotInboundMessage,
  type QQBotRuntimeStatusSnapshot,
  type QQBotTransportTarget
} from '../../types'
import { IMAGE_DELIVERY_FALLBACK_TEXT } from '../deliverySync'
import { EndpointOperationQueue } from '../endpointOperationQueue'
import { InboundMessageDeduplicator } from '../inboundDeduplicator'
import { buildPendingInteractionText } from '../pendingInteractionText'
import { RemoteBindingStore } from '../../binding/store'
import { REMOTE_NO_RESPONSE_TEXT } from '../../conversation/blockRenderer'
import type { QQBotCommandRouteResult } from './commandRouter'
import { QQBotCommandRouter } from './commandRouter'
import type { RemoteConversationExecution } from '../../conversation/runner'
import { QQBotClient } from './qqbotClient'
import { QQBotGatewaySession, type QQBotGatewayBotUser } from './qqbotGatewaySession'
import { QQBotParser } from './qqbotParser'

// QQ refuses every further reply to the same message.
const QQBOT_MAX_PASSIVE_REPLIES = { c2c: 4, group: 5 }
// Kept for the message that lends its replies to the rest of an earlier turn: progress and answer.
const QQBOT_KEPT_REPLIES = 2
const QQBOT_LAST_REPLY_HINT =
  'QQ limits the replies to one message. If this request is answered in the app or expires, ' +
  'send /status or your next message to get the rest of the answer.'
const QQBOT_INTERNAL_ERROR_REPLY = 'An internal error occurred while processing your request.'
const QQBOT_TIMEOUT_REPLY = 'The current conversation timed out before finishing. Please try again.'

const sleep = async (ms: number): Promise<void> => {
  await new Promise((resolve) => setTimeout(resolve, ms))
}

type QQBotRuntimeDeps = {
  client: QQBotClient
  parser: QQBotParser
  router: QQBotCommandRouter
  bindingStore: RemoteBindingStore
  logger?: {
    error: (...params: unknown[]) => void
  }
  onStatusChange?: (snapshot: QQBotRuntimeStatusSnapshot) => void
  onFatalError?: (message: string) => void
}

type QQBotPendingProcessBatch = {
  keys: string[]
  ready: boolean
}

type QQBotToolBufferState = {
  sourceMessageId: string | null
  pendingProcessSegments: QQBotPendingProcessBatch[]
  lastProcessTextByKey: Map<string, string>
  flushedProcessKeys: Set<string>
}

type QQBotSendContext = {
  target: QQBotTransportTarget
  nextMsgSeq: number
  sentCount: number
  receivedAt: number
  /** Replies that the rest of an earlier turn has to leave for this message. */
  keptReplies: number
}

export class QQBotRuntime {
  private runId = 0
  private started = false
  private stopRequested = false
  private fatalErrorEmitted = false
  private readonly gateway: QQBotGatewaySession
  private statusSnapshot: QQBotRuntimeStatusSnapshot = {
    state: 'stopped',
    lastError: null,
    botUser: null
  }
  private readonly inboundDeduplicator = new InboundMessageDeduplicator()
  private readonly endpointOperations = new EndpointOperationQueue((runId) =>
    this.isCurrentRun(runId)
  )
  /** The replies that the newest message of each chat allows. */
  private readonly latestSendContexts = new Map<string, QQBotSendContext>()
  private readonly endpointToolBuffers = new Map<string, QQBotToolBufferState>()

  constructor(private readonly deps: QQBotRuntimeDeps) {
    this.gateway = new QQBotGatewaySession({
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
      onFatalError: (message) => {
        this.setStatus({
          state: 'error',
          lastError: message
        })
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
    this.setStatus({
      state: 'starting',
      lastError: null
    })

    try {
      await this.gateway.start()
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
    await this.gateway.stop()
    this.endpointOperations.clear()
    this.latestSendContexts.clear()
    this.endpointToolBuffers.clear()
    this.inboundDeduplicator.clear()
    this.setStatus({
      state: 'stopped'
    })
  }

  getStatusSnapshot(): QQBotRuntimeStatusSnapshot {
    return { ...this.statusSnapshot }
  }

  private isCurrentRun(runId: number): boolean {
    return this.runId === runId && this.started && !this.stopRequested
  }

  private async acceptDispatch(
    payload: Parameters<QQBotParser['parseDispatch']>[0],
    runId: number
  ): Promise<void> {
    if (!this.isCurrentRun(runId)) {
      return
    }

    const parsed = this.deps.parser.parseDispatch(payload)
    if (!parsed) {
      return
    }

    if (
      this.inboundDeduplicator.remember(`${parsed.chatType}:${parsed.chatId}:${parsed.messageId}`)
    ) {
      return
    }

    // QQ counts its reply window from here, so the wait in the queue is part of it.
    const receivedAt = Date.now()
    const endpointKey = buildQQBotEndpointKey(parsed.chatType, parsed.chatId)
    if (parsed.command?.name === 'stop') {
      await this.processInboundMessage(parsed, runId, receivedAt)
      return
    }

    const sendContext = this.createReplyContext(parsed, receivedAt)
    sendContext.keptReplies = QQBOT_KEPT_REPLIES
    this.latestSendContexts.set(endpointKey, sendContext)
    this.endpointOperations.enqueue(endpointKey, runId, async () => {
      sendContext.keptReplies = 0
      await this.processInboundMessage(parsed, runId, receivedAt, sendContext)
    })
  }

  private async processInboundMessage(
    parsed: QQBotInboundMessage,
    runId: number,
    receivedAt: number = Date.now(),
    sendContext: QQBotSendContext = this.createReplyContext(parsed, receivedAt)
  ): Promise<void> {
    if (!this.isCurrentRun(runId)) {
      return
    }

    try {
      const waitedMs = Date.now() - receivedAt
      if (waitedMs >= QQBOT_REPLY_DEADLINE_MS) {
        // The agent could not deliver its answer anymore, so it does not start.
        if (waitedMs < QQBOT_REPLY_WINDOW_MS) {
          await this.sendText(sendContext, QQBOT_TIMEOUT_REPLY)
        }
        return
      }

      const routed = await this.deps.router.handleMessage(parsed)
      if (!this.isCurrentRun(runId)) {
        return
      }

      await this.dispatchRouteResult(parsed, sendContext, routed, runId)
    } catch (error) {
      const diagnostics = {
        runId,
        target: sendContext.target,
        chatId: parsed.chatId,
        chatType: parsed.chatType,
        messageId: parsed.messageId,
        eventId: parsed.eventId
      }

      if (this.deps.logger?.error) {
        this.deps.logger.error(error, diagnostics)
      } else {
        console.error('[QQBotRuntime] Failed to handle dispatch:', error, diagnostics)
      }

      if (!this.isCurrentRun(runId)) {
        return
      }

      const endpointKey = buildQQBotEndpointKey(parsed.chatType, parsed.chatId)
      this.markBufferedProcessBatchesReady(endpointKey)
      await this.flushBufferedProcessMessages(endpointKey, sendContext, {
        reserveTerminalSlot: true
      }).catch(() => undefined)
      this.clearToolBuffer(endpointKey)
      this.deps.bindingStore.clearRemoteDeliveryState(endpointKey)
      await this.sendText(sendContext, QQBOT_INTERNAL_ERROR_REPLY).catch(() => undefined)
    }
  }

  private async dispatchRouteResult(
    message: QQBotInboundMessage,
    sendContext: QQBotSendContext,
    routed: QQBotCommandRouteResult,
    runId: number
  ): Promise<void> {
    for (const reply of routed.replies) {
      if (!this.isCurrentRun(runId)) {
        return
      }

      const sent = await this.sendText(sendContext, reply)
      if (!sent) {
        return
      }
    }

    if (!routed.conversation) {
      return
    }

    const endpointKey = buildQQBotEndpointKey(message.chatType, message.chatId)
    await this.endpointOperations.deliver(endpointKey, runId, routed.conversation, {
      deliver: async (execution) => {
        const context = this.findSendContext(endpointKey, sendContext) ?? sendContext
        await this.deliverConversation(message, context, execution, runId)
      },
      canDeliverRest: () => this.findSendContext(endpointKey, sendContext) !== null
    })
  }

  private async deliverConversation(
    message: QQBotInboundMessage,
    sendContext: QQBotSendContext,
    execution: RemoteConversationExecution,
    runId: number
  ): Promise<void> {
    const endpointKey = buildQQBotEndpointKey(message.chatType, message.chatId)
    this.clearToolBuffer(endpointKey)
    this.deps.bindingStore.clearRemoteDeliveryState(endpointKey)

    while (this.isCurrentRun(runId)) {
      const snapshot = await execution.getSnapshot()
      if (!this.isCurrentRun(runId)) {
        return
      }

      const sourceMessageId = this.getConversationSourceMessageId(message, execution, snapshot)
      const deliverySegments = getSnapshotDeliverySegments(snapshot, sourceMessageId)
      const timedOut = Date.now() - sendContext.receivedAt >= QQBOT_REPLY_DEADLINE_MS
      this.syncToolBuffer(endpointKey, sourceMessageId, deliverySegments, {
        flushTrailingBatch: snapshot.completed || timedOut
      })

      if (snapshot.completed) {
        if (snapshot.pendingInteraction) {
          await this.flushBufferedProcessMessages(endpointKey, sendContext, {
            reserveTerminalSlot: true
          })
          const text = buildPendingInteractionText(snapshot.pendingInteraction)
          const needsHint = execution.getRest && this.countFreeReplies(sendContext) <= 1
          await this.sendText(sendContext, needsHint ? `${text}\n\n${QQBOT_LAST_REPLY_HINT}` : text)
          this.clearToolBuffer(endpointKey)
          this.deps.bindingStore.clearRemoteDeliveryState(endpointKey)
          return
        }

        const finalText = this.getFinalDeliveryText(snapshot)
        const skipNoResponseTerminal = this.shouldSkipNoResponseTerminal(endpointKey, finalText)
        const didFlushProcessOutput = await this.flushBufferedProcessMessages(
          endpointKey,
          sendContext,
          {
            reserveTerminalSlot: Boolean(finalText) && !skipNoResponseTerminal
          }
        )

        if (finalText && (!skipNoResponseTerminal || !didFlushProcessOutput)) {
          await this.sendText(sendContext, finalText)
        }
        await this.sendGeneratedImages(sendContext, snapshot)
        this.clearToolBuffer(endpointKey)
        this.deps.bindingStore.clearRemoteDeliveryState(endpointKey)

        return
      }

      if (timedOut) {
        await this.flushBufferedProcessMessages(endpointKey, sendContext, {
          reserveTerminalSlot: true
        })
        await this.sendText(sendContext, QQBOT_TIMEOUT_REPLY)
        this.clearToolBuffer(endpointKey)
        this.deps.bindingStore.clearRemoteDeliveryState(endpointKey)
        return
      }

      await this.flushBufferedProcessMessages(endpointKey, sendContext, {
        reserveTerminalSlot: true
      })
      await sleep(TELEGRAM_STREAM_POLL_INTERVAL_MS)
    }
  }

  private getConversationSourceMessageId(
    message: QQBotInboundMessage,
    execution: RemoteConversationExecution,
    snapshot: Awaited<ReturnType<RemoteConversationExecution['getSnapshot']>>
  ): string | null {
    return (
      snapshot.messageId?.trim() ||
      execution.eventId?.trim() ||
      message.eventId?.trim() ||
      message.messageId?.trim() ||
      null
    )
  }

  private syncToolBuffer(
    endpointKey: string,
    sourceMessageId: string | null,
    segments: RemoteDeliverySegment[],
    options: {
      flushTrailingBatch: boolean
    }
  ): QQBotToolBufferState | null {
    const state = this.getOrCreateToolBuffer(endpointKey, sourceMessageId)
    if (!state) {
      return null
    }

    const pendingProcessSegments: QQBotPendingProcessBatch[] = []
    let currentBatchKeys: string[] = []

    for (const segment of segments) {
      if (segment.sourceMessageId !== state.sourceMessageId) {
        continue
      }

      const normalizedKey = segment.key.trim()
      const normalizedText = segment.text.trim()
      if (!normalizedKey || !normalizedText) {
        continue
      }

      if (segment.kind === 'process') {
        if (state.flushedProcessKeys.has(normalizedKey)) {
          continue
        }

        state.lastProcessTextByKey.set(normalizedKey, normalizedText)
        if (!currentBatchKeys.includes(normalizedKey)) {
          currentBatchKeys.push(normalizedKey)
        }
        continue
      }

      if (currentBatchKeys.length > 0) {
        pendingProcessSegments.push({
          keys: currentBatchKeys,
          ready: true
        })
        currentBatchKeys = []
      }
    }

    if (currentBatchKeys.length > 0) {
      pendingProcessSegments.push({
        keys: currentBatchKeys,
        ready: options.flushTrailingBatch
      })
    }

    state.pendingProcessSegments = pendingProcessSegments
    return state
  }

  private getOrCreateToolBuffer(
    endpointKey: string,
    sourceMessageId: string | null
  ): QQBotToolBufferState | null {
    const current = this.endpointToolBuffers.get(endpointKey)
    if (current) {
      if (!sourceMessageId || current.sourceMessageId === sourceMessageId) {
        return current
      }

      this.migrateToolBufferSourceMessageId(current, sourceMessageId)
      return current
    }

    if (!sourceMessageId) {
      return null
    }

    const nextState: QQBotToolBufferState = {
      sourceMessageId,
      pendingProcessSegments: [],
      lastProcessTextByKey: new Map(),
      flushedProcessKeys: new Set()
    }
    this.endpointToolBuffers.set(endpointKey, nextState)
    return nextState
  }

  private clearToolBuffer(endpointKey: string): void {
    this.endpointToolBuffers.delete(endpointKey)
  }

  private migrateToolBufferSourceMessageId(
    state: QQBotToolBufferState,
    nextSourceMessageId: string
  ): void {
    const previousSourceMessageId = state.sourceMessageId
    if (!previousSourceMessageId || previousSourceMessageId === nextSourceMessageId) {
      state.sourceMessageId = nextSourceMessageId
      return
    }

    const migratedLastProcessTextByKey = new Map<string, string>()
    for (const [key, text] of state.lastProcessTextByKey.entries()) {
      migratedLastProcessTextByKey.set(
        this.rewriteToolBufferKey(key, previousSourceMessageId, nextSourceMessageId),
        text
      )
    }

    state.lastProcessTextByKey = migratedLastProcessTextByKey
    state.flushedProcessKeys = new Set(
      [...state.flushedProcessKeys].map((key) =>
        this.rewriteToolBufferKey(key, previousSourceMessageId, nextSourceMessageId)
      )
    )
    state.pendingProcessSegments = state.pendingProcessSegments.map((batch) => ({
      ...batch,
      keys: this.dedupeKeysInOrder(
        batch.keys.map((key) =>
          this.rewriteToolBufferKey(key, previousSourceMessageId, nextSourceMessageId)
        )
      )
    }))
    state.sourceMessageId = nextSourceMessageId
  }

  private rewriteToolBufferKey(
    key: string,
    previousSourceMessageId: string,
    nextSourceMessageId: string
  ): string {
    const previousPrefix = `${previousSourceMessageId}:`
    if (!key.startsWith(previousPrefix)) {
      return key
    }

    return `${nextSourceMessageId}:${key.slice(previousPrefix.length)}`
  }

  private dedupeKeysInOrder(keys: string[]): string[] {
    const seenKeys = new Set<string>()
    const dedupedKeys: string[] = []

    for (const key of keys) {
      if (seenKeys.has(key)) {
        continue
      }

      seenKeys.add(key)
      dedupedKeys.push(key)
    }

    return dedupedKeys
  }

  private markBufferedProcessBatchesReady(endpointKey: string): void {
    const state = this.endpointToolBuffers.get(endpointKey)
    if (!state) {
      return
    }

    state.pendingProcessSegments = state.pendingProcessSegments.map((batch) => ({
      keys: [...batch.keys],
      ready: true
    }))
  }

  private async flushBufferedProcessMessages(
    endpointKey: string,
    sendContext: QQBotSendContext,
    options: {
      reserveTerminalSlot: boolean
    }
  ): Promise<boolean> {
    const state = this.endpointToolBuffers.get(endpointKey)
    if (!state || state.pendingProcessSegments.length === 0) {
      return false
    }

    const retainedBatches: QQBotPendingProcessBatch[] = []
    let didFlushProcessOutput = false

    for (let index = 0; index < state.pendingProcessSegments.length; index += 1) {
      const batch = state.pendingProcessSegments[index]
      if (!batch.ready) {
        retainedBatches.push(batch)
        continue
      }

      const reservedSlots = options.reserveTerminalSlot ? 1 : 0
      if (this.countFreeReplies(sendContext) <= reservedSlots) {
        retainedBatches.push(batch, ...state.pendingProcessSegments.slice(index + 1))
        state.pendingProcessSegments = retainedBatches
        return didFlushProcessOutput
      }

      const processText = this.buildBufferedProcessText(state, batch)
      if (!processText) {
        this.markProcessBatchFlushed(state, batch)
        continue
      }

      const sent = await this.sendText(sendContext, processText)
      if (!sent) {
        retainedBatches.push(batch, ...state.pendingProcessSegments.slice(index + 1))
        state.pendingProcessSegments = retainedBatches
        return didFlushProcessOutput
      }

      didFlushProcessOutput = true
      this.markProcessBatchFlushed(state, batch)
    }

    state.pendingProcessSegments = retainedBatches
    return didFlushProcessOutput
  }

  private buildBufferedProcessText(
    state: QQBotToolBufferState,
    batch: QQBotPendingProcessBatch
  ): string {
    return batch.keys
      .map((key) => state.lastProcessTextByKey.get(key)?.trim() || '')
      .filter((text) => text.length > 0)
      .join('\n')
      .trim()
  }

  private markProcessBatchFlushed(
    state: QQBotToolBufferState,
    batch: QQBotPendingProcessBatch
  ): void {
    for (const key of batch.keys) {
      state.flushedProcessKeys.add(key)
      state.lastProcessTextByKey.delete(key)
    }
  }

  private shouldSkipNoResponseTerminal(endpointKey: string, finalText: string): boolean {
    if (finalText !== REMOTE_NO_RESPONSE_TEXT) {
      return false
    }

    const state = this.endpointToolBuffers.get(endpointKey)
    if (!state) {
      return false
    }

    return state.pendingProcessSegments.some((batch) => {
      if (!batch.ready) {
        return false
      }

      return batch.keys.some((key) => {
        const processText = state.lastProcessTextByKey.get(key)?.trim() || ''
        return processText.length > 0
      })
    })
  }

  private getFinalDeliveryText(
    snapshot: Awaited<ReturnType<RemoteConversationExecution['getSnapshot']>>
  ): string {
    const finalText = snapshot.finalText?.trim() ?? ''
    if (finalText) {
      return finalText
    }
    const fullText = snapshot.fullText?.trim() ?? ''
    const text = snapshot.text?.trim() ?? ''
    if ((snapshot.generatedImages?.length ?? 0) > 0 && !fullText && !text) {
      return ''
    }
    return fullText || text
  }

  private createSendContext(
    target: QQBotTransportTarget,
    nextMsgSeq: number,
    receivedAt: number = Date.now()
  ): QQBotSendContext {
    return {
      target,
      nextMsgSeq: Math.max(1, nextMsgSeq),
      sentCount: 0,
      receivedAt,
      keptReplies: 0
    }
  }

  private createReplyContext(message: QQBotInboundMessage, receivedAt: number): QQBotSendContext {
    return this.createSendContext(
      { chatType: message.chatType, openId: message.chatId, msgId: message.messageId },
      message.messageSeq,
      receivedAt
    )
  }

  /** The message that a turn can reply to: its own, or the newest one when its own is used up. */
  private findSendContext(endpointKey: string, own: QQBotSendContext): QQBotSendContext | null {
    if (own.sentCount < this.getReplyLimit(own)) {
      return own
    }

    const latest = this.latestSendContexts.get(endpointKey)
    return latest &&
      this.countFreeReplies(latest) > 0 &&
      Date.now() - latest.receivedAt < QQBOT_REPLY_DEADLINE_MS
      ? latest
      : null
  }

  private countFreeReplies(sendContext: QQBotSendContext): number {
    return this.getReplyLimit(sendContext) - sendContext.sentCount - sendContext.keptReplies
  }

  private getReplyLimit(sendContext: QQBotSendContext): number {
    return QQBOT_MAX_PASSIVE_REPLIES[sendContext.target.chatType]
  }

  private async sendText(sendContext: QQBotSendContext, text: string): Promise<string | null> {
    const normalized = text.trim()
    if (!normalized || this.countFreeReplies(sendContext) <= 0) {
      return null
    }

    const currentMsgSeq = sendContext.nextMsgSeq
    sendContext.nextMsgSeq += 1
    sendContext.sentCount += 1

    if (sendContext.target.chatType === 'c2c') {
      const response = await this.deps.client.sendC2CMessage({
        openId: sendContext.target.openId,
        msgId: sendContext.target.msgId,
        msgSeq: currentMsgSeq,
        content: normalized
      })
      return response.id?.trim() || null
    }

    const response = await this.deps.client.sendGroupMessage({
      groupOpenId: sendContext.target.openId,
      msgId: sendContext.target.msgId,
      msgSeq: currentMsgSeq,
      content: normalized
    })
    return response.id?.trim() || null
  }

  private async sendGeneratedImages(
    sendContext: QQBotSendContext,
    snapshot: Awaited<ReturnType<RemoteConversationExecution['getSnapshot']>>
  ): Promise<void> {
    for (const asset of snapshot.generatedImages ?? []) {
      if (this.countFreeReplies(sendContext) <= 0) {
        return
      }

      const currentMsgSeq = sendContext.nextMsgSeq
      sendContext.nextMsgSeq += 1
      sendContext.sentCount += 1

      try {
        if (sendContext.target.chatType === 'c2c') {
          await this.deps.client.sendC2CImage({
            openId: sendContext.target.openId,
            msgId: sendContext.target.msgId,
            msgSeq: currentMsgSeq,
            filePath: asset.path
          })
        } else {
          await this.deps.client.sendGroupImage({
            groupOpenId: sendContext.target.openId,
            msgId: sendContext.target.msgId,
            msgSeq: currentMsgSeq,
            filePath: asset.path
          })
        }
      } catch (error) {
        console.warn('[QQBotRuntime] Failed to send generated image:', {
          path: asset.path,
          error
        })
        sendContext.sentCount -= 1
        sendContext.nextMsgSeq -= 1
        await this.sendText(sendContext, IMAGE_DELIVERY_FALLBACK_TEXT).catch(() => undefined)
      }
    }
  }

  private setBotUser(botUser: QQBotGatewayBotUser): void {
    this.setStatus({
      botUser: {
        id: botUser.id,
        username: botUser.username
      }
    })
  }

  private handleGatewayStatusChange(snapshot: QQBotRuntimeStatusSnapshot): void {
    this.setStatus({
      state: snapshot.state,
      lastError: snapshot.lastError,
      botUser: snapshot.botUser ?? this.statusSnapshot.botUser
    })
  }

  private setStatus(
    patch: Partial<QQBotRuntimeStatusSnapshot> & {
      state?: QQBotRuntimeStatusSnapshot['state']
    }
  ): void {
    const nextStatus = {
      ...this.statusSnapshot,
      ...patch
    }
    this.statusSnapshot = nextStatus
    this.deps.onStatusChange?.(this.getStatusSnapshot())

    if (nextStatus.state !== 'error') {
      this.fatalErrorEmitted = false
      return
    }

    if (patch.lastError && !this.fatalErrorEmitted) {
      this.fatalErrorEmitted = true
      this.deps.onFatalError?.(patch.lastError)
    }
  }
}
