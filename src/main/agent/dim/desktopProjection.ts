import type { SessionEventPublisher } from '@/events/sessionEventRouter'
import type { SessionStatusPublisherPorts, DeepChatOutputPort } from '@/agent/shared/output'
import {
  buildAssistantDeliverySegments,
  buildAssistantPreviewMarkdown,
  buildAssistantResponseMarkdown,
  extractWaitingInteraction
} from '@/agent/shared/sessionUpdates'
import type {
  AssistantMessageBlock,
  MessageMetadata,
  SessionStatus
} from '@shared/types/agent-interface'
import type { DimProjection } from './messageProjection'
import type { DimEvent, DimModelProgressNotice } from './sessionConnection'

interface ProjectionOptions {
  output: DeepChatOutputPort
  publishEvent: SessionEventPublisher
  publishStatus: SessionStatusPublisherPorts['publishStatus']
  completed(sessionId: string): void
  committed?(sessionId: string, event: DimEvent): void
  reset?(sessionId: string): void
}

interface ActiveTurnStreamState {
  turnId: string
  messageId: string
  updatedAt: number
  committedBlocks: AssistantMessageBlock[]
  committedTextChars: Map<string, number>
  committedThinkingChars: Map<string, number>
  progressStartedAt: Map<string, number>
  lastRevision: number
  lastSignature: string | null
  lastProgress: DimModelProgressNotice | null
}

function countUnicodeScalars(text: string): number {
  let count = 0
  let i = 0
  while (i < text.length) {
    const cp = text.codePointAt(i)
    i += cp !== undefined && cp > 0xffff ? 2 : 1
    count += 1
  }
  return count
}

function sliceUnicodeScalars(text: string, skipScalars: number): string {
  if (skipScalars <= 0) return text
  let skipped = 0
  let i = 0
  while (i < text.length && skipped < skipScalars) {
    const cp = text.codePointAt(i)
    i += cp !== undefined && cp > 0xffff ? 2 : 1
    skipped += 1
  }
  return text.slice(i)
}

function settleLoadingBlocks(
  blocks: AssistantMessageBlock[],
  types: ReadonlyArray<'reasoning_content' | 'content'>,
  now: number
): void {
  for (let i = 0; i < blocks.length; i += 1) {
    const blk = blocks[i]
    if (blk.status !== 'loading') continue
    if (blk.type === 'reasoning_content' && types.includes('reasoning_content')) {
      blocks[i] = {
        ...blk,
        status: 'success',
        reasoning_time: blk.reasoning_time ?? {
          start: blk.timestamp,
          end: Math.max(blk.timestamp, now)
        }
      }
    } else if (blk.type === 'content' && types.includes('content')) {
      blocks[i] = { ...blk, status: 'success' }
    }
  }
}

function overlayModelProgress(
  state: ActiveTurnStreamState,
  progress: DimModelProgressNotice | null
): AssistantMessageBlock[] {
  const blocks = state.committedBlocks.map((block) => ({ ...block }))
  if (!progress || !progress.requestId || progress.turnId !== state.turnId) {
    return blocks
  }
  const now = Date.now()
  const requestId = progress.requestId

  if (progress.thinking.length > 0) {
    const committed = state.committedThinkingChars.get(requestId) ?? 0
    if (progress.thinkingOffset <= committed) {
      const remaining = sliceUnicodeScalars(progress.thinking, committed - progress.thinkingOffset)
      if (remaining.length > 0) {
        const partId = progress.thinkingPartId || `progress-thinking:${requestId}`
        const startedAt = progress.thinkingStartedAt ?? state.progressStartedAt.get(partId) ?? now
        state.progressStartedAt.set(partId, startedAt)
        const existingIdx = blocks.findIndex(
          (b) =>
            b.type === 'reasoning_content' &&
            ((progress.thinkingPartId && b.id === progress.thinkingPartId) ||
              (b.status === 'loading' && b === blocks.at(-1)))
        )
        if (existingIdx !== -1) {
          const prev = blocks[existingIdx]
          blocks[existingIdx] = {
            ...prev,
            content: `${prev.content ?? ''}${remaining}`,
            status: 'loading',
            timestamp: progress.thinkingStartedAt ?? prev.timestamp
          }
        } else {
          blocks.push({
            id: partId,
            type: 'reasoning_content',
            content: remaining,
            status: 'loading',
            timestamp: startedAt
          })
        }
      }
    }
  }

  if (progress.text.length > 0) {
    const committed = state.committedTextChars.get(requestId) ?? 0
    if (progress.textOffset <= committed) {
      const remaining = sliceUnicodeScalars(progress.text, committed - progress.textOffset)
      if (remaining.length > 0) {
        if (progress.thinking.length === 0) {
          settleLoadingBlocks(blocks, ['reasoning_content'], now)
        }
        const partId = progress.textPartId || `progress-text:${requestId}`
        const existingIdx = blocks.findIndex(
          (b) =>
            b.type === 'content' &&
            ((progress.textPartId && b.id === progress.textPartId) ||
              (b.status === 'loading' && b === blocks.at(-1)))
        )
        if (existingIdx !== -1) {
          const prev = blocks[existingIdx]
          blocks[existingIdx] = {
            ...prev,
            content: `${prev.content ?? ''}${remaining}`,
            status: 'loading'
          }
        } else {
          blocks.push({
            id: partId,
            type: 'content',
            content: remaining,
            status: 'loading',
            timestamp: now
          })
        }
      }
    }
  }

  const tools = progress.tools ?? []
  if (tools.length > 0) {
    const settleTypes: Array<'reasoning_content' | 'content'> = []
    if (progress.thinking.length === 0) settleTypes.push('reasoning_content')
    if (progress.text.length === 0) settleTypes.push('content')
    if (settleTypes.length > 0) settleLoadingBlocks(blocks, settleTypes, now)
    for (const tool of tools) {
      const blockId = `${requestId}:${tool.callId}`
      const alreadyCommitted = blocks.some(
        (b) =>
          b.type === 'tool_call' &&
          (b.id === blockId ||
            (b.tool_call?.id === tool.callId && b.extra?.dimRequestId === requestId))
      )
      if (alreadyCommitted) continue
      const startedAt = state.progressStartedAt.get(blockId) ?? now
      state.progressStartedAt.set(blockId, startedAt)
      blocks.push({
        id: blockId,
        type: 'tool_call',
        status: 'loading',
        timestamp: startedAt,
        extra: { dimRequestId: requestId },
        tool_call: {
          id: tool.callId,
          name: tool.name,
          params: tool.arguments
        }
      })
    }
  }

  if (progress.retry) {
    const retryId = `progress-retry:${requestId}:${progress.retry.attempt}`
    const startedAt = state.progressStartedAt.get(retryId) ?? now
    state.progressStartedAt.set(retryId, startedAt)
    blocks.push({
      id: retryId,
      type: 'action',
      action_type: 'rate_limit',
      status: 'loading',
      timestamp: startedAt,
      content: progress.retry.reason ?? '',
      extra: {
        retryAttempt: progress.retry.attempt,
        retryMaxAttempts: progress.retry.maxAttempts,
        retryAtMs: progress.retry.retryAtMs,
        ...(progress.retry.kind ? { retryKind: progress.retry.kind } : {}),
        ...(progress.retry.reason ? { retryReason: progress.retry.reason } : {})
      }
    })
  }

  return blocks
}

function blocksSignature(blocks: readonly AssistantMessageBlock[]): string {
  return blocks
    .map(
      (b) =>
        `${b.id ?? ''}:${b.type}:${b.action_type ?? ''}:${b.status}:${b.content?.length ?? 0}:${b.tool_call?.params?.length ?? 0}:${b.tool_call?.response?.length ?? 0}:${b.extra?.retryAttempt ?? ''}:${b.extra?.retryAtMs ?? ''}`
    )
    .join('|')
}

export class DimDesktopProjection {
  private readonly observedStatus = new Map<string, SessionStatus>()
  private readonly activeTurns = new Map<string, ActiveTurnStreamState>()
  private readonly pendingProgressBeforeTurn = new Map<string, DimModelProgressNotice>()
  private readonly startedAt = Date.now()
  constructor(private readonly options: ProjectionOptions) {}

  apply(projection: DimProjection, removedMessageIds?: string[]): void {
    const { binding, messages, completed } = projection
    const sessionId = binding.sessionId
    if (projection.event) this.options.committed?.(sessionId, projection.event)
    if (projection.resetTranscript) {
      this.activeTurns.delete(sessionId)
      this.pendingProgressBeforeTurn.delete(sessionId)
      this.options.reset?.(sessionId)
    }
    const previous = this.observedStatus.get(sessionId)
    this.observedStatus.set(sessionId, binding.status)
    const statusChange =
      previous !== binding.status
        ? { sessionId, status: binding.status, changed: true, updatedAt: Date.now() }
        : null
    if (statusChange && !completed) this.options.publishStatus(statusChange)
    if (projection.boundSubmission) {
      this.options.publishStatus({
        sessionId,
        status: binding.status,
        changed: false,
        updatedAt: Date.now(),
        messageId: projection.boundSubmission.messageId,
        requestId: projection.boundSubmission.requestId,
        submissionId: projection.boundSubmission.submissionId
      })
    }
    const changedRecords = messages.filter(
      (message) =>
        message.role === 'user' ||
        message.status !== 'pending' ||
        (JSON.parse(message.metadata) as MessageMetadata).dim?.revision === 0
    )
    const removed = [...new Set([...(removedMessageIds ?? []), ...(projection.retractions ?? [])])]
    if (changedRecords.length || removed.length)
      this.options.publishEvent('sessions.messages.changed', {
        sessionId,
        messages: changedRecords,
        ...(removed.length ? { removedMessageIds: removed } : {}),
        version: Date.now()
      })
    if (
      projection.inputEvents?.some((event) => event.type === 'input') ||
      projection.consumedInputs?.length ||
      projection.retractions?.length
    )
      this.options.publishEvent('sessions.pendingInputs.changed', {
        sessionId,
        version: Date.now()
      })

    const eventKey = projection.event ? `${projection.event.type}/${projection.event.name}` : null
    const eventRequestId =
      typeof projection.event?.data.request_id === 'string'
        ? projection.event.data.request_id
        : null
    const eventDelta =
      typeof projection.event?.data.delta === 'string' ? projection.event.data.delta : ''

    for (const message of messages) {
      if (message.role !== 'assistant') continue
      const metadata = JSON.parse(message.metadata) as MessageMetadata
      if (metadata.messageType === 'compaction') continue
      const blocks = JSON.parse(message.content) as AssistantMessageBlock[]
      const requestId = binding.activeTurnId ?? completed?.requestId
      if (!requestId) continue

      let state = this.activeTurns.get(sessionId)
      if (!state || state.turnId !== requestId || state.messageId !== message.id) {
        const earlyProgress = this.pendingProgressBeforeTurn.get(sessionId) ?? null
        const matchingProgress =
          earlyProgress && earlyProgress.turnId === requestId ? earlyProgress : null
        if (matchingProgress) this.pendingProgressBeforeTurn.delete(sessionId)
        state = {
          turnId: requestId,
          messageId: message.id,
          updatedAt: message.updatedAt,
          committedBlocks: blocks,
          committedTextChars: new Map(),
          committedThinkingChars: new Map(),
          progressStartedAt: new Map(),
          lastRevision: -1,
          lastSignature: null,
          lastProgress: matchingProgress
        }
        this.activeTurns.set(sessionId, state)
      } else {
        state.updatedAt = message.updatedAt
        state.committedBlocks = blocks
      }

      if (eventKey === 'step/text' && eventRequestId && eventDelta.length > 0) {
        state.committedTextChars.set(
          eventRequestId,
          (state.committedTextChars.get(eventRequestId) ?? 0) + countUnicodeScalars(eventDelta)
        )
      } else if (eventKey === 'step/thinking' && eventRequestId && eventDelta.length > 0) {
        state.committedThinkingChars.set(
          eventRequestId,
          (state.committedThinkingChars.get(eventRequestId) ?? 0) + countUnicodeScalars(eventDelta)
        )
      } else if (
        completed ||
        eventKey === 'step/model-output-end' ||
        eventKey === 'step/tool-call'
      ) {
        state.lastProgress = null
      }

      // Preserve any live uncommitted progress tail across committed flushes so text never shrinks.
      const effectiveBlocks = completed ? blocks : overlayModelProgress(state, state.lastProgress)
      const dimRevision = metadata.dim?.revision ?? 0
      const revision = Math.max(dimRevision, state.lastRevision + 1)
      state.lastRevision = revision
      state.lastSignature = blocksSignature(effectiveBlocks)

      this.options.output.streamSnapshot({
        kind: 'snapshot',
        requestId,
        sessionId,
        messageId: message.id,
        updatedAt: message.updatedAt,
        revision,
        blocks: effectiveBlocks
      })
      this.options.output.sessionUpdate({
        sessionId,
        kind: 'blocks',
        messageId: message.id,
        requestId,
        updatedAt: message.updatedAt,
        responseMarkdown: buildAssistantResponseMarkdown(effectiveBlocks),
        previewMarkdown: buildAssistantPreviewMarkdown(effectiveBlocks),
        deliverySegments: buildAssistantDeliverySegments(message.id, effectiveBlocks),
        waitingInteraction: extractWaitingInteraction(effectiveBlocks, message.id)
      })
      const usage = {
        inputTokens: metadata.inputTokens ?? 0,
        outputTokens: metadata.outputTokens ?? 0,
        totalTokens: metadata.totalTokens ?? 0,
        cachedInputTokens: metadata.cachedInputTokens ?? 0
      }
      if (Object.values(usage).some((value) => value > 0))
        this.options.publishStatus({
          sessionId,
          status: binding.status,
          changed: false,
          updatedAt: message.updatedAt,
          usage
        })
    }
    if (completed) {
      this.activeTurns.delete(sessionId)
      this.pendingProgressBeforeTurn.delete(sessionId)
      this.options.publishStatus({
        sessionId,
        status: binding.status,
        changed: Boolean(statusChange),
        updatedAt: statusChange?.updatedAt ?? Date.now(),
        messageId: completed.messageId,
        requestId: completed.requestId,
        ...(completed.error ? { error: completed.error } : {})
      })
      const terminal = messages.find((message) => message.id === completed.messageId)
      if (completed.error)
        this.options.output.streamFailed({
          sessionId,
          requestId: completed.requestId,
          messageId: completed.messageId,
          failedAt: terminal?.updatedAt ?? Date.now(),
          error: completed.error
        })
      else
        this.options.output.streamCompleted({
          sessionId,
          requestId: completed.requestId,
          messageId: completed.messageId,
          completedAt: terminal?.updatedAt ?? Date.now()
        })
      if (
        terminal &&
        terminal.updatedAt >= this.startedAt &&
        (JSON.parse(terminal.metadata) as MessageMetadata).runOutcome === 'completed'
      )
        this.options.completed(sessionId)
    }
  }

  applyProgress(sessionId: string, progress: DimModelProgressNotice): void {
    const hasOutput =
      progress.thinking.length > 0 ||
      progress.text.length > 0 ||
      (progress.tools?.length ?? 0) > 0 ||
      Boolean(progress.retry)
    if (!progress.turnId || !progress.requestId || !hasOutput) {
      const state = this.activeTurns.get(sessionId)
      if (state && (!progress.turnId || state.turnId === progress.turnId)) {
        const hadRetryOnly =
          Boolean(state.lastProgress?.retry) &&
          state.lastProgress!.thinking.length === 0 &&
          state.lastProgress!.text.length === 0 &&
          (state.lastProgress!.tools?.length ?? 0) === 0
        state.lastProgress = null
        if (hadRetryOnly) {
          const effectiveBlocks = overlayModelProgress(state, null)
          const sig = blocksSignature(effectiveBlocks)
          if (sig !== state.lastSignature) {
            state.lastSignature = sig
            const revision = state.lastRevision + 1
            state.lastRevision = revision
            const updatedAt = Math.max(state.updatedAt, Date.now())
            state.updatedAt = updatedAt
            this.options.output.streamSnapshot({
              kind: 'snapshot',
              requestId: state.turnId,
              sessionId,
              messageId: state.messageId,
              updatedAt,
              revision,
              blocks: effectiveBlocks
            })
          }
        }
      }
      if (!progress.turnId) {
        this.pendingProgressBeforeTurn.delete(sessionId)
      }
      return
    }
    const state = this.activeTurns.get(sessionId)
    if (!state || state.turnId !== progress.turnId) {
      this.pendingProgressBeforeTurn.set(sessionId, progress)
      return
    }
    state.lastProgress = progress
    const effectiveBlocks = overlayModelProgress(state, progress)
    const sig = blocksSignature(effectiveBlocks)
    if (sig === state.lastSignature) return
    state.lastSignature = sig
    const revision = state.lastRevision + 1
    state.lastRevision = revision
    const updatedAt = Math.max(state.updatedAt, Date.now())
    state.updatedAt = updatedAt
    this.options.output.streamSnapshot({
      kind: 'snapshot',
      requestId: state.turnId,
      sessionId,
      messageId: state.messageId,
      updatedAt,
      revision,
      blocks: effectiveBlocks
    })
  }

  forget(sessionId: string): void {
    this.observedStatus.delete(sessionId)
    this.activeTurns.delete(sessionId)
    this.pendingProgressBeforeTurn.delete(sessionId)
  }
}
