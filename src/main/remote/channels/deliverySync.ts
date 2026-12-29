import {
  appendTerminalDeliverySegment,
  createDeliveryState,
  getFinalDeliveryText,
  getSnapshotDeliverySegments,
  isDeliveryStateCompatible,
  prepareDeliveryStateForSource
} from '../delivery/segments'
import type { RemoteBindingStore, RemoteDeliveryState } from '../binding/store'
import type { RemoteConversationExecution } from '../conversation/runner'
import {
  TELEGRAM_STREAM_POLL_INTERVAL_MS,
  type RemoteDeliverySegment,
  type RemoteGeneratedImageAsset,
  type RemotePendingInteraction
} from '../types'
import { deferPartialClosingFence } from './markdownChunks'

export const IMAGE_DELIVERY_FALLBACK_TEXT = '[Image] Delivery failed - see local copy in the app.'

const sleep = (ms: number): Promise<void> =>
  new Promise((resolve) => {
    setTimeout(resolve, ms)
  })

export const loadRemoteDeliveryState = <MessageId extends string | number | null>(
  bindingStore: RemoteBindingStore,
  endpointKey: string,
  normalizeMessageIds: (messageIds: Array<string | number | null>) => MessageId[],
  includeEdits = false
): RemoteDeliveryState<MessageId> | null => {
  const state = bindingStore.getRemoteDeliveryState(endpointKey)
  if (!state) {
    return null
  }

  return {
    sourceMessageId: state.sourceMessageId,
    segments: state.segments.map((segment) => ({
      key: segment.key,
      kind: segment.kind,
      messageIds: normalizeMessageIds(segment.messageIds),
      lastText: segment.lastText,
      ...(includeEdits ? { edits: segment.edits } : {})
    }))
  }
}

export const deliverGeneratedImages = async (
  images: RemoteGeneratedImageAsset[] | undefined,
  sendImage: (asset: RemoteGeneratedImageAsset) => Promise<unknown>,
  sendFallback: (message: string) => Promise<unknown>,
  onError: (asset: RemoteGeneratedImageAsset, error: unknown) => void
): Promise<void> => {
  for (const asset of images ?? []) {
    try {
      await sendImage(asset)
    } catch (error) {
      onError(asset, error)
      await sendFallback(IMAGE_DELIVERY_FALLBACK_TEXT)
    }
  }
}

interface ChunkedConversationDeliveryOptions<MessageId extends string | number | null> {
  bindingStore: RemoteBindingStore
  endpointKey: string
  execution: RemoteConversationExecution
  isCurrentRun: () => boolean
  loadDeliveryState: () => RemoteDeliveryState<MessageId> | null
  syncSegments: (
    state: RemoteDeliveryState<MessageId>,
    segments: RemoteDeliverySegment[],
    isStreaming: boolean
  ) => Promise<RemoteDeliveryState<MessageId>>
  sendPendingInteraction: (interaction: RemotePendingInteraction) => Promise<void>
  clearStateOnPending?: boolean
  sendFallbackFinalText: (finalText: string) => Promise<unknown>
  sendGeneratedImages: (
    snapshot: Awaited<ReturnType<RemoteConversationExecution['getSnapshot']>>
  ) => Promise<void>
  onStreamingTick?: () => Promise<void>
}

export const runChunkedConversationDelivery = async <MessageId extends string | number | null>(
  options: ChunkedConversationDeliveryOptions<MessageId>
): Promise<void> => {
  while (options.isCurrentRun()) {
    const snapshot = await options.execution.getSnapshot()
    if (!options.isCurrentRun()) {
      return
    }

    const sourceMessageId = snapshot.messageId ?? options.execution.eventId ?? null
    let deliveryState = await prepareDeliveryStateForSource(
      options.bindingStore,
      options.endpointKey,
      sourceMessageId,
      options.loadDeliveryState()
    )
    if (!options.isCurrentRun()) {
      return
    }
    let deliverySegments = getSnapshotDeliverySegments(snapshot, sourceMessageId)

    if (sourceMessageId) {
      deliveryState = deliveryState ?? createDeliveryState(sourceMessageId)
    }

    if (snapshot.completed) {
      if (snapshot.pendingInteraction) {
        if (deliveryState && deliverySegments.length > 0) {
          await options.syncSegments(deliveryState, deliverySegments, false)
        }
        await options.sendPendingInteraction(snapshot.pendingInteraction)
        if (options.clearStateOnPending && options.isCurrentRun()) {
          options.bindingStore.clearRemoteDeliveryState(options.endpointKey)
        }
        return
      }

      const finalText = getFinalDeliveryText(snapshot)
      deliverySegments = appendTerminalDeliverySegment(deliverySegments, sourceMessageId, finalText)

      if (deliveryState) {
        if (deliverySegments.length > 0) {
          await options.syncSegments(deliveryState, deliverySegments, false)
        }
        if (!options.isCurrentRun()) {
          return
        }
        options.bindingStore.clearRemoteDeliveryState(options.endpointKey)
      } else if (finalText) {
        await options.sendFallbackFinalText(finalText)
      }
      await options.sendGeneratedImages(snapshot)
      return
    }

    if (deliveryState && deliverySegments.length > 0) {
      await options.syncSegments(deliveryState, deliverySegments, true)
    }

    await options.onStreamingTick?.()
    await sleep(TELEGRAM_STREAM_POLL_INTERVAL_MS)
  }
}

interface SyncChunkedDeliverySegmentsOptions<MessageId extends string | number | null> {
  bindingStore: RemoteBindingStore
  endpointKey: string
  state: RemoteDeliveryState<MessageId>
  segments: RemoteDeliverySegment[]
  isStreaming?: boolean
  isStillCurrent?: () => boolean
  chunkText: (text: string) => string[]
  sendChunk: (chunk: string) => Promise<MessageId | null | undefined>
  updateChunk: (messageId: NonNullable<MessageId>, chunk: string) => Promise<void>
  deleteChunk?: (messageId: NonNullable<MessageId>) => Promise<void>
  keepEmptyMessageId?: boolean
  persistEachWrite?: boolean
  maxEditsPerMessage?: number
  canEditLive?: (edits: { count: number; editedAt: number }) => boolean
}

export const syncChunkedDeliverySegments = async <MessageId extends string | number | null>(
  options: SyncChunkedDeliverySegmentsOptions<MessageId>
): Promise<RemoteDeliveryState<MessageId>> => {
  const { bindingStore, endpointKey, segments, isStreaming = false, isStillCurrent } = options
  if (segments.length === 0) {
    return options.state
  }

  let nextState = options.state
  if (!isDeliveryStateCompatible(nextState, segments)) {
    bindingStore.clearRemoteDeliveryState(endpointKey)
    nextState = createDeliveryState(options.state.sourceMessageId)
  }

  const syncedSegments: RemoteDeliveryState<MessageId>['segments'] = []
  for (const [index, segment] of segments.entries()) {
    if (isStillCurrent && !isStillCurrent()) {
      return nextState
    }

    const syncedSegment = await syncChunkedDeliverySegment(
      options,
      nextState.segments[index] ?? null,
      segment,
      isStreaming && index === segments.length - 1,
      options.persistEachWrite
        ? (deliveredSegment) => {
            // After a disconnect this still counts for the same turn, but not for a newer one.
            const stored = bindingStore.getRemoteDeliveryState(endpointKey)
            if (
              isStillCurrent &&
              !isStillCurrent() &&
              stored &&
              stored.sourceMessageId !== nextState.sourceMessageId
            ) {
              return
            }
            bindingStore.rememberRemoteDeliveryState(endpointKey, {
              sourceMessageId: nextState.sourceMessageId,
              segments: [
                ...syncedSegments,
                deliveredSegment,
                ...nextState.segments.slice(index + 1)
              ]
            })
          }
        : undefined
    )
    syncedSegments.push(syncedSegment)
  }

  if (isStillCurrent && !isStillCurrent()) {
    return nextState
  }

  const finalState: RemoteDeliveryState<MessageId> = {
    sourceMessageId: nextState.sourceMessageId,
    segments: syncedSegments
  }
  bindingStore.rememberRemoteDeliveryState(endpointKey, finalState)
  return finalState
}

const syncChunkedDeliverySegment = async <MessageId extends string | number | null>(
  options: SyncChunkedDeliverySegmentsOptions<MessageId>,
  existing: RemoteDeliveryState<MessageId>['segments'][number] | null,
  segment: RemoteDeliverySegment,
  canGrow: boolean,
  onDelivered?: (segment: RemoteDeliveryState<MessageId>['segments'][number]) => void
): Promise<RemoteDeliveryState<MessageId>['segments'][number]> => {
  const normalized = segment.text.trim()
  const chunks = options.chunkText(normalized)
  const nextChunks = canGrow
    ? deferPartialClosingFence(chunks, existing?.messageIds.length ?? 0)
    : chunks

  const describe = (
    messageIds: MessageId[],
    edits?: { count: number; editedAt: number }
  ): RemoteDeliveryState<MessageId>['segments'][number] => ({
    key: segment.key,
    kind: segment.kind,
    messageIds: [...messageIds],
    lastText: normalized,
    ...(edits !== undefined ? { edits } : {})
  })

  const pushSentId = (messageIds: MessageId[], messageId: MessageId | null | undefined): void => {
    if (options.keepEmptyMessageId) {
      messageIds.push((messageId ?? null) as MessageId)
      return
    }
    if (messageId !== null && messageId !== undefined && messageId !== '') {
      messageIds.push(messageId)
    }
  }

  const previousChunks = existing?.lastText ? options.chunkText(existing.lastText) : []
  const needsFullSend =
    !existing ||
    nextChunks.length < existing.messageIds.length ||
    previousChunks.length < existing.messageIds.length ||
    previousChunks
      .slice(0, Math.max(0, existing.messageIds.length - 1))
      .some((chunk, index) => chunk !== nextChunks[index])

  if (needsFullSend) {
    if (existing && options.deleteChunk) {
      for (const messageId of existing.messageIds) {
        if (messageId) {
          await options.deleteChunk(messageId as NonNullable<MessageId>)
        }
      }
    }

    const messageIds: MessageId[] = []
    for (const chunk of nextChunks) {
      if (options.isStillCurrent && !options.isStillCurrent()) {
        break
      }
      pushSentId(messageIds, await options.sendChunk(chunk))
      onDelivered?.(describe(messageIds))
    }

    return describe(messageIds)
  }

  const messageIds = [...existing.messageIds]
  const editableIndex = Math.max(0, messageIds.length - 1)
  const retainedCount = Math.min(messageIds.length, nextChunks.length)
  let edits = existing.edits

  for (let index = editableIndex; index < retainedCount; index += 1) {
    if (previousChunks[index] === nextChunks[index]) {
      continue
    }

    const messageId = messageIds[index]
    if (!messageId) {
      continue
    }

    if (options.maxEditsPerMessage && edits && edits.count >= options.maxEditsPerMessage) {
      messageIds[index] = ((await options.sendChunk(nextChunks[index])) ?? null) as MessageId
      edits = undefined
      onDelivered?.(describe(messageIds, edits))
      continue
    }

    if (
      canGrow &&
      index === nextChunks.length - 1 &&
      edits &&
      options.canEditLive &&
      !options.canEditLive(edits)
    ) {
      return existing
    }

    await options.updateChunk(messageId as NonNullable<MessageId>, nextChunks[index])
    if (options.maxEditsPerMessage) {
      edits = { count: (edits?.count ?? 0) + 1, editedAt: Date.now() }
    }
    onDelivered?.(describe(messageIds, edits))
  }

  for (let index = messageIds.length; index < nextChunks.length; index += 1) {
    if (options.isStillCurrent && !options.isStillCurrent()) {
      break
    }
    pushSentId(messageIds, await options.sendChunk(nextChunks[index]))
    if (options.maxEditsPerMessage) {
      edits = undefined
    }
    onDelivered?.(describe(messageIds, edits))
  }

  return describe(messageIds, edits)
}
