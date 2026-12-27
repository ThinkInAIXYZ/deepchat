import type { RemoteBindingStore, RemoteDeliveryState } from '../binding/store'
import type { RemoteConversationSnapshot } from '../conversation/runner'
import { REMOTE_NO_RESPONSE_TEXT } from '../conversation/blockRenderer'
import type { RemoteDeliverySegment } from '../types'
import { withoutPartialClosingFence } from '../channels/markdownChunks'

export function createDeliveryState(sourceMessageId: string) {
  return { sourceMessageId, segments: [] }
}

export async function prepareDeliveryStateForSource<MessageId>(
  bindingStore: RemoteBindingStore,
  endpointKey: string,
  sourceMessageId: string | null,
  state: RemoteDeliveryState<MessageId> | null
): Promise<RemoteDeliveryState<MessageId> | null> {
  if (sourceMessageId && state?.sourceMessageId === sourceMessageId) return state
  if (state) bindingStore.clearRemoteDeliveryState(endpointKey)
  return sourceMessageId ? createDeliveryState(sourceMessageId) : null
}

export function getSnapshotDeliverySegments(
  snapshot: RemoteConversationSnapshot,
  sourceMessageId: string | null
): RemoteDeliverySegment[] {
  if (snapshot.deliverySegments !== undefined) {
    return snapshot.deliverySegments.filter((segment) => segment.text.trim().length > 0)
  }

  if (!sourceMessageId) {
    return []
  }

  const segments: RemoteDeliverySegment[] = []
  const traceText = snapshot.traceText?.trim() || ''
  const answerText = snapshot.text?.trim() || ''

  if (traceText) {
    segments.push({
      key: `${sourceMessageId}:legacy:process`,
      kind: 'process',
      text: traceText,
      sourceMessageId
    })
  }

  if (answerText) {
    segments.push({
      key: `${sourceMessageId}:legacy:answer`,
      kind: 'answer',
      text: answerText,
      sourceMessageId
    })
  }

  return segments
}

export function getFinalDeliveryText(snapshot: RemoteConversationSnapshot): string {
  const finalText = snapshot.finalText?.trim() ?? ''
  if (finalText) {
    return finalText
  }
  if ((snapshot.generatedImages?.length ?? 0) > 0) {
    return ''
  }
  return (snapshot.fullText ?? snapshot.text).trim()
}

export function appendTerminalDeliverySegment(
  segments: RemoteDeliverySegment[],
  sourceMessageId: string | null,
  finalText: string
): RemoteDeliverySegment[] {
  const normalized = finalText.trim()
  if (!sourceMessageId || !normalized) {
    return segments
  }

  const lastAnswerSegment = segments.findLast((segment) => segment.kind === 'answer')
  if (lastAnswerSegment?.text === normalized) {
    return segments
  }

  if (normalized === REMOTE_NO_RESPONSE_TEXT && segments.length > 0) {
    return segments
  }

  return [
    ...segments,
    {
      key: `${sourceMessageId}:terminal`,
      kind: 'terminal',
      text: normalized,
      sourceMessageId
    }
  ]
}

// Only the last segment of a running reply can still grow. Text that was already sent in full,
// for example before a question to the user, is not shortened again.
export function holdBackPartialFence(
  segments: RemoteDeliverySegment[],
  state: RemoteDeliveryState
): RemoteDeliverySegment[] {
  const last = segments.at(-1)
  if (!last || state.segments[segments.length - 1]?.lastText === last.text.trim()) {
    return segments
  }

  return [...segments.slice(0, -1), { ...last, text: withoutPartialClosingFence(last.text) }]
}

export function isDeliveryStateCompatible(
  state: RemoteDeliveryState,
  segments: RemoteDeliverySegment[]
): boolean {
  if (segments.length < state.segments.length) {
    return false
  }

  return state.segments.every((segment, index) => segments[index]?.key === segment.key)
}
