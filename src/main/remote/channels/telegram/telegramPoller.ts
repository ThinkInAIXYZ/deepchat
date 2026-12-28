import {
  getSnapshotDeliverySegments,
  getFinalDeliveryText,
  appendTerminalDeliverySegment,
  isDeliveryStateCompatible,
  prepareDeliveryStateForSource,
  createDeliveryState
} from '../../delivery/segments'
import {
  TELEGRAM_REMOTE_REACTION_EMOJI,
  TELEGRAM_REMOTE_POLL_LIMIT,
  TELEGRAM_REMOTE_POLL_TIMEOUT_SEC,
  TELEGRAM_STREAM_POLL_INTERVAL_MS,
  TELEGRAM_TYPING_DELAY_MS,
  type RemoteDeliverySegment,
  type RemotePendingInteraction,
  type TelegramInboundEvent,
  type TelegramInboundMessage,
  type TelegramInlineKeyboardMarkup,
  type TelegramOutboundAction,
  type TelegramPollerStatusSnapshot,
  type TelegramTransportTarget
} from '../../types'
import { RemoteBindingStore, type RemoteDeliveryState } from '../../binding/store'
import {
  RemoteCommandRouter,
  type RemoteCommandRouteContinuation,
  type RemoteCommandRouteResult
} from '../../conversation/commandRouter'
import type { RemoteConversationExecution } from '../../conversation/runner'
import { EndpointOperationQueue } from '../endpointOperationQueue'
import { chunkTelegramText } from './telegramOutbound'
import { deferPartialClosingFence } from '../markdownChunks'
import { convertMarkdownToTelegramHtml } from './telegramMarkdown'
import { buildTelegramPendingInteractionPrompt } from './telegramInteractionPrompt'
import { TelegramApiRequestError, TelegramClient, type TelegramRawUpdate } from './telegramClient'
import { TelegramParser } from './telegramParser'

const POLL_BACKOFF_MS = [1_000, 2_000, 5_000, 10_000, 30_000] as const
const CALLBACK_QUERY_ACK_TIMEOUT_MS = 500

const sleep = (ms: number, signal?: AbortSignal): Promise<void> => {
  if (signal?.aborted) {
    return Promise.resolve()
  }

  return new Promise((resolve) => {
    const timeout = setTimeout(() => {
      signal?.removeEventListener('abort', handleAbort)
      resolve()
    }, ms)

    const handleAbort = () => {
      clearTimeout(timeout)
      signal?.removeEventListener('abort', handleAbort)
      resolve()
    }

    signal?.addEventListener('abort', handleAbort, { once: true })
  })
}

type TelegramPollerDeps = {
  client: TelegramClient
  parser: TelegramParser
  router: RemoteCommandRouter
  bindingStore: RemoteBindingStore
  onStatusChange?: (snapshot: TelegramPollerStatusSnapshot) => void
  onFatalError?: (message: string) => void
}

type CallbackQueryAcknowledger = {
  answer: (answer?: { text?: string; showAlert?: boolean }) => Promise<void>
}

type TelegramRemoteDeliveryState = RemoteDeliveryState<number | null>

export class TelegramPoller {
  private stopRequested = false
  private loopPromise: Promise<void> | null = null
  private activePollController: AbortController | null = null
  private runId = 0
  private readonly backgroundTasks = new Set<Promise<void>>()
  private readonly endpointOperations = new EndpointOperationQueue((runId) =>
    this.isCurrentRun(runId)
  )
  private statusSnapshot: TelegramPollerStatusSnapshot = {
    state: 'stopped',
    lastError: null,
    botUser: null
  }

  constructor(private readonly deps: TelegramPollerDeps) {}

  async start(): Promise<void> {
    if (this.loopPromise) {
      return
    }

    this.stopRequested = false
    const runId = ++this.runId
    this.loopPromise = this.runLoop(runId).finally(() => {
      this.loopPromise = null
      if (this.isCurrentRun(runId) && this.statusSnapshot.state !== 'error') {
        this.setStatus({
          state: 'stopped'
        })
      }
    })
  }

  async stop(): Promise<void> {
    this.stopRequested = true
    this.runId += 1
    this.activePollController?.abort()
    const loop = this.loopPromise
    if (loop) {
      await loop
    }
    this.backgroundTasks.clear()
    this.endpointOperations.clear()
    this.setStatus({
      state: 'stopped'
    })
  }

  getStatusSnapshot(): TelegramPollerStatusSnapshot {
    return { ...this.statusSnapshot }
  }

  private async runLoop(runId: number): Promise<void> {
    let backoffIndex = 0

    while (this.isCurrentRun(runId)) {
      const pollSignal = this.createPollSignal()
      let updates: TelegramRawUpdate[]

      try {
        await this.ensureBotIdentity()
        this.setStatus({
          state: 'running',
          lastError: null
        })

        updates = await this.deps.client.getUpdates({
          offset: this.deps.bindingStore.getPollOffset(),
          limit: TELEGRAM_REMOTE_POLL_LIMIT,
          timeout: TELEGRAM_REMOTE_POLL_TIMEOUT_SEC,
          allowedUpdates: ['message', 'callback_query'],
          signal: pollSignal
        })

        backoffIndex = 0
      } catch (error) {
        if (!this.isCurrentRun(runId)) {
          return
        }

        const lastError = error instanceof Error ? error.message : String(error)
        if (this.isFatalPollError(error)) {
          this.setStatus({
            state: 'error',
            lastError
          })
          this.deps.onFatalError?.(lastError)
          return
        }

        const delay = POLL_BACKOFF_MS[Math.min(backoffIndex, POLL_BACKOFF_MS.length - 1)]
        backoffIndex += 1
        this.setStatus({
          state: 'backoff',
          lastError
        })
        await sleep(delay, pollSignal)
        continue
      }

      for (const update of updates) {
        if (!this.isCurrentRun(runId)) {
          return
        }

        this.deps.bindingStore.setPollOffset(update.update_id + 1)

        try {
          this.acceptUpdate(update, runId)
        } catch (error) {
          this.reportUpdateError(update.update_id, runId, error)
        }
      }
    }
  }

  // An answer can take minutes, so it must not keep the loop from reading /stop or other chats.
  private acceptUpdate(update: TelegramRawUpdate, runId: number): void {
    const parsed = this.deps.parser.parseUpdate(update)
    if (!parsed) {
      return
    }

    // Telegram drops a button press that is not answered in time, even when its chat is busy.
    const callbackAcknowledger =
      parsed.kind === 'callback_query'
        ? this.createCallbackQueryAcknowledger(parsed.callbackQueryId)
        : null
    const handle = async (onRouted?: () => void): Promise<void> => {
      try {
        await this.handleUpdate(parsed, runId, callbackAcknowledger, onRouted)
      } catch (error) {
        this.reportUpdateError(update.update_id, runId, error)
      }
    }

    const endpointKey = this.deps.bindingStore.getEndpointKey(parsed)
    if (parsed.kind === 'message' && parsed.command?.name === 'stop') {
      this.endpointOperations.enqueueStop(
        endpointKey,
        runId,
        async () => await handle(),
        async () => await this.deps.router.isTurnRunning(endpointKey)
      )
      return
    }

    this.endpointOperations.enqueue(endpointKey, runId, handle)
  }

  private reportUpdateError(updateId: number, runId: number, error: unknown): void {
    if (!this.isCurrentRun(runId)) {
      return
    }

    console.warn('[TelegramPoller] Failed to handle update:', { updateId, error })
  }

  private createPollSignal(): AbortSignal {
    this.activePollController?.abort()
    this.activePollController = new AbortController()
    return this.activePollController.signal
  }

  private async ensureBotIdentity(): Promise<void> {
    if (this.statusSnapshot.botUser) {
      return
    }

    const botUser = await this.deps.client.getMe()
    this.setStatus({
      botUser
    })
  }

  private async handleUpdate(
    parsed: TelegramInboundEvent,
    runId: number,
    callbackAcknowledger: CallbackQueryAcknowledger | null,
    onRouted?: () => void
  ): Promise<void> {
    const target: TelegramTransportTarget = {
      chatId: parsed.chatId,
      messageThreadId: parsed.messageThreadId
    }

    const messageForRouting =
      parsed.kind === 'message' ? await this.resolveMessageAttachments(parsed) : parsed
    if (!this.isCurrentRun(runId)) {
      return
    }

    let routed: Awaited<ReturnType<RemoteCommandRouter['handleMessage']>>
    try {
      routed = await this.deps.router.handleMessage(messageForRouting, () =>
        this.isCurrentRun(runId)
      )
    } catch (error) {
      if (callbackAcknowledger) {
        await callbackAcknowledger.answer()
      }
      throw error
    }
    // The agent is running from here on, so /stop can cancel it.
    onRouted?.()

    if (callbackAcknowledger) {
      await callbackAcknowledger.answer(routed.callbackAnswer)
    }

    await this.dispatchRouteResult(
      target,
      routed,
      runId,
      messageForRouting.kind === 'message' && !messageForRouting.command ? messageForRouting : null
    )

    if (routed.deferred) {
      this.scheduleDeferredRouteResult(target, routed.deferred, runId)
    }
  }

  private async resolveMessageAttachments(
    message: TelegramInboundMessage
  ): Promise<TelegramInboundMessage> {
    if ((message.attachments ?? []).length === 0) {
      return message
    }

    const attachments = await Promise.all(
      (message.attachments ?? []).map(async (attachment) => {
        if (!attachment.fileId || attachment.data) {
          return attachment
        }

        try {
          const downloaded = await this.deps.client.downloadFileBase64(attachment.fileId)
          return {
            ...attachment,
            data: downloaded.data,
            size: attachment.size ?? downloaded.size
          }
        } catch (error) {
          console.warn('[TelegramPoller] Failed to download Telegram attachment:', {
            messageId: message.messageId,
            filename: attachment.filename,
            error
          })
          return attachment
        }
      })
    )

    return {
      ...message,
      attachments
    }
  }

  private scheduleDeferredRouteResult(
    target: TelegramTransportTarget,
    deferred: Promise<RemoteCommandRouteContinuation>,
    runId: number
  ): void {
    const task = Promise.resolve()
      .then(async () => {
        const continuation = await deferred
        if (!this.isCurrentRun(runId)) {
          return
        }

        await this.dispatchRouteResult(target, continuation, runId)
      })
      .catch((error) => {
        console.warn('[TelegramPoller] Deferred route dispatch failed:', error)
      })
      .finally(() => {
        this.backgroundTasks.delete(task)
      })

    this.backgroundTasks.add(task)
  }

  private async dispatchRouteResult(
    target: TelegramTransportTarget,
    routed:
      | Pick<RemoteCommandRouteResult, 'replies' | 'outboundActions' | 'conversation'>
      | RemoteCommandRouteContinuation,
    runId: number,
    reactionMessage: TelegramInboundMessage | null = null
  ): Promise<void> {
    if (!this.isCurrentRun(runId)) {
      return
    }

    for (const reply of routed.replies ?? []) {
      if (!this.isCurrentRun(runId)) {
        return
      }
      await this.sendChunkedMessage(target, reply)
    }

    if (routed.outboundActions?.length) {
      if (!this.isCurrentRun(runId)) {
        return
      }
      try {
        await this.dispatchOutboundActions(target, routed.outboundActions)
      } catch (error) {
        // The approved execution is already running even if its prompt was deleted.
        if (!routed.conversation) throw error
        console.warn('[TelegramPoller] Failed to update interaction prompt:', error)
      }
    }

    if (!routed.conversation) {
      return
    }

    if (reactionMessage) {
      await this.setIncomingReaction(reactionMessage.chatId, reactionMessage.messageId)
    }

    try {
      await this.deliverConversation(target, routed.conversation, runId)
    } finally {
      if (reactionMessage) {
        await this.clearIncomingReaction(reactionMessage.chatId, reactionMessage.messageId)
      }
    }
  }

  private async deliverConversation(
    target: TelegramTransportTarget,
    execution: NonNullable<
      Awaited<ReturnType<RemoteCommandRouter['handleMessage']>>['conversation']
    >,
    runId: number
  ): Promise<void> {
    const startedAt = Date.now()
    let typingSent = false
    const endpointKey = this.deps.bindingStore.getEndpointKey(target)

    while (this.isCurrentRun(runId)) {
      const snapshot = await execution.getSnapshot()
      if (!this.isCurrentRun(runId)) {
        return
      }

      const sourceMessageId = snapshot.messageId ?? execution.eventId ?? null
      let deliveryState = this.getStoredDeliveryState(endpointKey)
      deliveryState = await prepareDeliveryStateForSource(
        this.deps.bindingStore,
        endpointKey,
        sourceMessageId,
        deliveryState
      )
      let deliverySegments = getSnapshotDeliverySegments(snapshot, sourceMessageId)

      if (sourceMessageId) {
        deliveryState = deliveryState ?? createDeliveryState(sourceMessageId)
      }

      if (snapshot.completed) {
        if (snapshot.pendingInteraction) {
          if (deliveryState && deliverySegments.length > 0) {
            deliveryState = await this.syncDeliverySegments(
              target,
              endpointKey,
              deliveryState,
              deliverySegments
            )
          }
          await this.sendPendingInteractionPrompt(target, snapshot.pendingInteraction)
          return
        }

        const finalText = getFinalDeliveryText(snapshot)
        deliverySegments = appendTerminalDeliverySegment(
          deliverySegments,
          sourceMessageId,
          finalText
        )

        if (deliveryState) {
          if (deliverySegments.length > 0) {
            deliveryState = await this.syncDeliverySegments(
              target,
              endpointKey,
              deliveryState,
              deliverySegments
            )
          }
          this.deps.bindingStore.clearRemoteDeliveryState(endpointKey)
        } else if (finalText) {
          await this.sendChunkedMessage(target, finalText)
        }
        await this.sendGeneratedImages(target, snapshot)
        return
      }

      if (deliveryState && deliverySegments.length > 0) {
        deliveryState = await this.syncDeliverySegments(
          target,
          endpointKey,
          deliveryState,
          deliverySegments,
          true
        )
      }

      if (!typingSent && Date.now() - startedAt >= TELEGRAM_TYPING_DELAY_MS) {
        typingSent = true
        await this.sendTyping(target)
      }

      await sleep(TELEGRAM_STREAM_POLL_INTERVAL_MS)
    }
  }

  private getStoredDeliveryState(endpointKey: string): TelegramRemoteDeliveryState | null {
    const state = this.deps.bindingStore.getRemoteDeliveryState(endpointKey)
    if (!state) {
      return null
    }

    return {
      sourceMessageId: state.sourceMessageId,
      segments: state.segments.map((segment) => ({
        key: segment.key,
        kind: segment.kind,
        messageIds: segment.messageIds.filter(
          (messageId): messageId is number | null =>
            typeof messageId === 'number' || messageId === null
        ),
        lastText: segment.lastText
      }))
    }
  }

  private rememberDeliveryState(
    endpointKey: string,
    state: TelegramRemoteDeliveryState
  ): TelegramRemoteDeliveryState {
    this.deps.bindingStore.rememberRemoteDeliveryState(endpointKey, state)
    return state
  }

  private async sendGeneratedImages(
    target: TelegramTransportTarget,
    snapshot: Awaited<ReturnType<RemoteConversationExecution['getSnapshot']>>
  ): Promise<void> {
    for (const asset of snapshot.generatedImages ?? []) {
      try {
        await this.deps.client.sendPhoto(target, asset.path)
      } catch (error) {
        console.warn('[TelegramPoller] Failed to send generated image:', {
          path: asset.path,
          error
        })
        await this.sendChunkedMessage(
          target,
          '[Image] Delivery failed - see local copy in the app.'
        )
      }
    }
  }

  private async syncDeliverySegments(
    target: TelegramTransportTarget,
    endpointKey: string,
    state: TelegramRemoteDeliveryState,
    segments: RemoteDeliverySegment[],
    isStreaming = false
  ): Promise<TelegramRemoteDeliveryState> {
    if (segments.length === 0) {
      return state
    }

    let nextState = state
    if (!isDeliveryStateCompatible(nextState, segments)) {
      this.deps.bindingStore.clearRemoteDeliveryState(endpointKey)
      nextState = createDeliveryState(state.sourceMessageId)
    }

    const syncedSegments: TelegramRemoteDeliveryState['segments'] = []

    for (const [index, segment] of segments.entries()) {
      const syncedSegment = await this.syncDeliverySegment(
        target,
        nextState.segments[index] ?? null,
        segment,
        isStreaming && index === segments.length - 1
      )
      syncedSegments.push(syncedSegment)
    }

    return this.rememberDeliveryState(endpointKey, {
      sourceMessageId: nextState.sourceMessageId,
      segments: syncedSegments
    })
  }

  private async syncDeliverySegment(
    target: TelegramTransportTarget,
    existing: TelegramRemoteDeliveryState['segments'][number] | null,
    segment: RemoteDeliverySegment,
    canGrow: boolean
  ): Promise<TelegramRemoteDeliveryState['segments'][number]> {
    const normalized = segment.text.trim()
    const chunks = chunkTelegramText(normalized)
    const nextChunks = canGrow
      ? deferPartialClosingFence(chunks, existing?.messageIds.length ?? 0)
      : chunks

    if (!existing) {
      const messageIds: number[] = []
      for (const chunk of nextChunks) {
        messageIds.push(await this.sendChunk(target, chunk))
      }

      return {
        key: segment.key,
        kind: segment.kind,
        messageIds,
        lastText: normalized
      }
    }

    const previousChunks = existing.lastText ? chunkTelegramText(existing.lastText) : []
    if (
      nextChunks.length < existing.messageIds.length ||
      previousChunks.length < existing.messageIds.length ||
      previousChunks
        .slice(0, Math.max(0, existing.messageIds.length - 1))
        .some((chunk, index) => chunk !== nextChunks[index])
    ) {
      const messageIds: number[] = []
      for (const chunk of nextChunks) {
        messageIds.push(await this.sendChunk(target, chunk))
      }

      return {
        key: segment.key,
        kind: segment.kind,
        messageIds,
        lastText: normalized
      }
    }

    const messageIds = [...existing.messageIds]
    const editableIndex = Math.max(0, messageIds.length - 1)
    const retainedCount = Math.min(messageIds.length, nextChunks.length)

    for (let index = editableIndex; index < retainedCount; index += 1) {
      if (previousChunks[index] === nextChunks[index]) {
        continue
      }

      const messageId = messageIds[index]
      if (!messageId) {
        continue
      }

      await this.editMessageText(target, {
        type: 'editMessageText',
        messageId,
        text: nextChunks[index],
        replyMarkup: null
      })
    }

    for (let index = messageIds.length; index < nextChunks.length; index += 1) {
      messageIds.push(await this.sendChunk(target, nextChunks[index]))
    }

    return {
      key: segment.key,
      kind: segment.kind,
      messageIds,
      lastText: normalized
    }
  }

  private async sendTyping(target: TelegramTransportTarget): Promise<void> {
    try {
      await this.deps.client.sendChatAction(target, 'typing')
    } catch (error) {
      console.warn('[TelegramPoller] Failed to send typing action:', error)
    }
  }

  private async sendChunkedMessage(target: TelegramTransportTarget, text: string): Promise<void> {
    for (const chunk of chunkTelegramText(text)) {
      await this.sendChunk(target, chunk)
    }
  }

  private async sendChunk(
    target: TelegramTransportTarget,
    text: string,
    replyMarkup?: TelegramInlineKeyboardMarkup
  ): Promise<number> {
    try {
      return await this.deps.client.sendMessage(
        target,
        convertMarkdownToTelegramHtml(text),
        replyMarkup,
        { parseMode: 'HTML' }
      )
    } catch (error) {
      if (this.isTelegramEntityParseError(error)) {
        return await this.deps.client.sendMessage(target, text, replyMarkup)
      }

      throw error
    }
  }

  private async sendPendingInteractionPrompt(
    target: TelegramTransportTarget,
    interaction: RemotePendingInteraction
  ): Promise<void> {
    const endpointKey = this.deps.bindingStore.getEndpointKey(target)
    const token = this.deps.bindingStore.createPendingInteractionState(endpointKey, interaction)
    const prompt = buildTelegramPendingInteractionPrompt(interaction, token)

    if (prompt.replyMarkup) {
      await this.sendChunk(target, prompt.text, prompt.replyMarkup)
      return
    }

    await this.sendChunkedMessage(target, prompt.text)
  }

  private async dispatchOutboundActions(
    target: TelegramTransportTarget,
    actions: TelegramOutboundAction[]
  ): Promise<void> {
    for (const action of actions) {
      if (action.type === 'sendMessage') {
        if (action.replyMarkup) {
          await this.sendChunk(target, action.text, action.replyMarkup)
          continue
        }

        await this.sendChunkedMessage(target, action.text)
        continue
      }

      await this.editMessageText(target, action)
    }
  }

  private async editMessageText(
    target: TelegramTransportTarget,
    action: Extract<TelegramOutboundAction, { type: 'editMessageText' }>
  ): Promise<void> {
    try {
      await this.deps.client.editMessageText({
        target,
        messageId: action.messageId,
        text: convertMarkdownToTelegramHtml(action.text),
        replyMarkup: action.replyMarkup ?? undefined,
        parseMode: 'HTML'
      })
    } catch (error) {
      if (this.isMessageNotModifiedError(error)) {
        return
      }

      if (this.isTelegramEntityParseError(error)) {
        try {
          await this.deps.client.editMessageText({
            target,
            messageId: action.messageId,
            text: action.text,
            replyMarkup: action.replyMarkup ?? undefined
          })
        } catch (fallbackError) {
          if (this.isMessageNotModifiedError(fallbackError)) {
            return
          }
          throw fallbackError
        }
        return
      }

      throw error
    }
  }

  private async setIncomingReaction(chatId: number, messageId: number): Promise<void> {
    try {
      await this.deps.client.setMessageReaction({
        chatId,
        messageId,
        emoji: TELEGRAM_REMOTE_REACTION_EMOJI
      })
    } catch (error) {
      console.warn('[TelegramPoller] Failed to set message reaction:', error)
    }
  }

  private async clearIncomingReaction(chatId: number, messageId: number): Promise<void> {
    try {
      await this.deps.client.setMessageReaction({
        chatId,
        messageId,
        emoji: null
      })
    } catch (error) {
      console.warn('[TelegramPoller] Failed to clear message reaction:', error)
    }
  }

  private async answerCallbackQuery(
    callbackQueryId: string,
    answer?: {
      text?: string
      showAlert?: boolean
    }
  ): Promise<void> {
    try {
      await this.deps.client.answerCallbackQuery({
        callbackQueryId,
        text: answer?.text,
        showAlert: answer?.showAlert
      })
    } catch (error) {
      if (this.isExpiredCallbackQueryError(error)) {
        return
      }

      console.warn('[TelegramPoller] Failed to answer callback query:', error)
    }
  }

  private createCallbackQueryAcknowledger(callbackQueryId: string): CallbackQueryAcknowledger {
    let answered = false
    const timer = setTimeout(() => {
      if (answered) {
        return
      }

      answered = true
      void this.answerCallbackQuery(callbackQueryId)
    }, CALLBACK_QUERY_ACK_TIMEOUT_MS)

    return {
      answer: async (answer) => {
        clearTimeout(timer)
        if (answered) {
          return
        }

        answered = true
        await this.answerCallbackQuery(callbackQueryId, answer)
      }
    }
  }

  private isExpiredCallbackQueryError(error: unknown): boolean {
    return (
      error instanceof TelegramApiRequestError &&
      error.code === 400 &&
      /query is too old|query id is invalid|response timeout expired/i.test(error.message)
    )
  }

  private isMessageNotModifiedError(error: unknown): boolean {
    return (
      error instanceof TelegramApiRequestError &&
      error.code === 400 &&
      /message is not modified/i.test(error.message)
    )
  }

  private isTelegramEntityParseError(error: unknown): boolean {
    return (
      error instanceof TelegramApiRequestError &&
      error.code === 400 &&
      /parse entities|can't parse entities|unsupported start tag|can't find end tag/i.test(
        error.message
      )
    )
  }

  private isFatalPollError(error: unknown): boolean {
    if (error instanceof TelegramApiRequestError) {
      return typeof error.code === 'number' && error.code >= 400 && error.code < 500
        ? error.code !== 429
        : false
    }

    if (!(error instanceof Error)) {
      return false
    }

    return error.message.includes('terminated by other getUpdates request')
  }

  private isCurrentRun(runId: number): boolean {
    return this.runId === runId && !this.stopRequested
  }

  private setStatus(
    patch: Partial<TelegramPollerStatusSnapshot> & {
      state?: TelegramPollerStatusSnapshot['state']
    }
  ): void {
    this.statusSnapshot = {
      ...this.statusSnapshot,
      ...patch
    }
    this.deps.onStatusChange?.(this.getStatusSnapshot())
  }
}
