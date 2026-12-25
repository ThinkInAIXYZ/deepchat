import { toAppSessionId } from '@/agent/shared/agentSessionIds'
import type { SessionKind } from '@shared/types/agent-interface'
import type {
  MemoryAuditInput,
  MemoryAuditReceipt,
  MemorySessionReader,
  MemorySourceRange
} from '@/memory/runtimeContracts'
import type { ChatMessageRecord } from '@shared/types/agent-interface'
import {
  buildMemoryContextWithManifest,
  DIRECTIVE_TOKEN_CEILING,
  estimateTokens,
  resolveInjectionTokenBudget
} from '@/memory/injection'
import type {
  MemoryExecutionToken,
  MemoryInjectionResult,
  MemoryRuntimePort
} from '@/memory/injection'
import { BUILTIN_DEEPCHAT_AGENT_ID } from '@/agent/shared/agentDescriptors'
import { withSoftDeadline } from '@/memory/core/asyncDeadline'
import { buildEffectiveTapeView } from '@/tape/domain/effectiveView'
import type { MemoryIngestionMessage, MemoryIngestionProjection } from '@/memory/ports'
export type { MemoryIngestionProjection } from '@/memory/ports'
import type { DeepChatTapeEntryRow } from '@/tape/domain/entry'
import type { TapeNonContextEntryReader } from '@/tape/ports/capabilities'
import {
  MEMORY_EXTRACTION_CHUNKS_PER_QUEUE_TASK,
  buildMemoryExtractionChunks,
  type MemoryExtractionChunk,
  type MemoryExtractionMessage
} from '@/memory/session/memoryExtractionChunks'
import { isRetiredWorkflowResultMessageMetadata } from '@shared/orchestration/retiredWorkflowData'
import type {
  MemoryIngestionDrainOutcome,
  MemoryIngestionObserver
} from '@/memory/session/memoryIngestionObserver'
import {
  EMPTY_DIRECTIVE_CONTEXT_CONTRIBUTION,
  EMPTY_MEMORY_CONTEXT_CONTRIBUTION,
  EMPTY_MEMORY_PROMPT_CONTRIBUTION,
  type DirectiveContextContribution,
  type MemoryContextContribution,
  type MemoryPromptContribution,
  type MemoryPromptContributor,
  type MemorySessionHandle
} from '@/memory/session/memoryPromptContributor'

const MEMORY_INJECTION_ACCESS_TURN_TTL_MS = 30 * 60 * 1000
const MEMORY_INJECTION_ACCESS_MAX_TURNS_PER_SESSION = 128
const CONTRIBUTION_REUSE_MAX_ENTRIES = 64
export const MEMORY_INJECTION_TIMEOUT_MS = 4_000
const MEMORY_INGESTION_PROJECTION_RETRY_COOLDOWN_MS = 30_000
const MEMORY_INGESTION_PROJECTION_FAILURE_CACHE_LIMIT = 256
const MEMORY_INGESTION_DRAIN_TIMEOUT_MS = 5_000
const MEMORY_FALLBACK_MIN_DELTA = 6
const MEMORY_MIN_AGENTIC_TEXT_CHARS = 160

interface MemoryInjectionAccessTurnEntry {
  ids: Set<string>
  touchedAt: number
}

interface MemoryAdmissionWindow {
  chunks: MemoryExtractionChunk[]
  hadToolUse: boolean
  visibleTextChars: number
}

/**
 * A caller-scoped slot for reusing one contribution, e.g. one model turn: the same key asks for
 * the block that is already in that request history instead of one more retrieval.
 */
export interface MemoryContributionReuse {
  readonly key: string
}

interface ReusedContribution {
  readonly sessionId: string
  readonly session: MemorySessionHandle
  readonly revision: string
  readonly contribution: MemoryPromptContribution
}

export interface MemoryRuntimeCoordinatorDependencies {
  memoryPort: MemoryRuntimePort
  getSession: MemorySessionReader
  identity: {
    getAgentId(sessionId: string): string | undefined
    getSessionKind(sessionId: string): SessionKind | null
  }
  getNextMessageOrderSeq(sessionId: string): number
  getMessagesUpToOrderSeq(sessionId: string, orderSeq: number): ChatMessageRecord[]
  getMemoryCursorOrderSeq(sessionId: string): number | null
  updateMemoryCursorOrderSeq(sessionId: string, orderSeq: number): void
  rewindMemoryCursorOrderSeq(sessionId: string, orderSeq: number): void
  audit(input: MemoryAuditInput): Promise<MemoryAuditReceipt>
  readIngestionRange?(
    sessionId: string,
    fromOrderSeqExclusive: number,
    toOrderSeqInclusive: number
  ): Promise<MemorySourceRange>
  tapeReader?: TapeNonContextEntryReader
  getIngestionProjection?(): MemoryIngestionProjection | undefined
}

export class MemoryRuntimeCoordinator implements MemoryPromptContributor, MemoryIngestionObserver {
  private memoryPort: MemoryRuntimePort
  private readonly extractionChains = new Map<string, Promise<void>>()
  private readonly extractionQueue = new Map<number, { sessionId: string; queuedAt: number }>()
  private nextExtractionQueueId = 0
  private readonly extractionEpochs = new Map<string, number>()
  private readonly extractionCancellation = new Map<
    string,
    { epoch: number; controller: AbortController }
  >()
  private readonly agentReassignmentDepthBySession = new Map<string, number>()
  private readonly ingestionProjectionRetryAfter = new Map<string, number>()
  private readonly injectionAccessByTurn = new Map<string, MemoryInjectionAccessTurnEntry>()
  private readonly reusedContributions = new Map<string, ReusedContribution>()
  private acceptingIngestion = true
  private ingestionAdmissionGeneration = 0

  constructor(private readonly deps: MemoryRuntimeCoordinatorDependencies) {
    this.memoryPort = deps.memoryPort
  }

  private runtimeState(sessionId: string): { providerId: string; modelId: string } | undefined {
    return this.deps.getSession(toAppSessionId(sessionId))
  }

  private assertCurrentSessionHandle(handle: MemorySessionHandle): void {
    if (this.deps.getSession(handle.sessionId)?.handle !== handle) {
      throw new Error(`Memory session scope was replaced: ${handle.sessionId}`)
    }
  }

  setPort(memoryPort: MemoryRuntimePort): void {
    this.memoryPort = memoryPort
  }

  initializeSession(sessionId: string): void {
    this.clearProjectionRetry(sessionId)
  }

  beginSessionDestroy(sessionId: string): void {
    this.bumpSessionEpoch(sessionId)
    this.clearReusedContributions(sessionId)
    for (const [queueId, entry] of this.extractionQueue) {
      if (entry.sessionId === sessionId) this.extractionQueue.delete(queueId)
    }
    this.observeExtractionQueue()
  }

  finishSessionDestroy(sessionId: string): void {
    this.clearProjectionRetry(sessionId)
    this.clearInjectionAccessForSession(sessionId)
    this.clearReusedContributions(sessionId)
  }

  async beginSessionAgentReassignment(sessionId: string): Promise<void> {
    this.agentReassignmentDepthBySession.set(
      sessionId,
      (this.agentReassignmentDepthBySession.get(sessionId) ?? 0) + 1
    )
    this.bumpSessionEpoch(sessionId)
    await this.waitForSession(sessionId)
  }

  finishSessionAgentReassignment(sessionId: string): void {
    const depth = this.agentReassignmentDepthBySession.get(sessionId) ?? 0
    if (depth <= 1) {
      this.agentReassignmentDepthBySession.delete(sessionId)
      return
    }
    this.agentReassignmentDepthBySession.set(sessionId, depth - 1)
  }

  clearProjectionRetry(sessionId: string): void {
    this.ingestionProjectionRetryAfter.delete(sessionId)
  }

  resetExtractionCursor(sessionId: string): void {
    this.bumpSessionEpoch(sessionId)
    this.deps.rewindMemoryCursorOrderSeq(sessionId, 0)
  }

  seedExtractionCursor(sessionId: string, orderSeq: number): void {
    this.bumpSessionEpoch(sessionId)
    this.deps.updateMemoryCursorOrderSeq(sessionId, orderSeq)
  }

  invalidateFromOrderSeq(sessionId: string, orderSeq: number): void {
    this.bumpSessionEpoch(sessionId)
    const memoryCursor = this.deps.getMemoryCursorOrderSeq(sessionId) ?? 0
    if (orderSeq <= memoryCursor) {
      this.deps.rewindMemoryCursorOrderSeq(sessionId, Math.max(0, Math.floor(orderSeq) - 1))
    }
  }

  async contribute(input: {
    readonly session: MemorySessionHandle
    readonly query: string
    readonly messageId?: string | null
    readonly signal?: AbortSignal
    readonly reuse?: MemoryContributionReuse
  }): Promise<MemoryPromptContribution> {
    try {
      input.signal?.throwIfAborted()
      this.assertCurrentSessionHandle(input.session)
      const sessionId = input.session.sessionId
      const agentId = this.resolveSessionAgentId(sessionId)
      if (!this.memoryPort.isEnabled(agentId)) {
        this.forgetReusedContribution(input.reuse?.key)
        return EMPTY_MEMORY_PROMPT_CONTRIBUTION
      }
      const executionToken = this.memoryPort.captureExecutionToken(agentId)
      const revision = this.contributionRevision(agentId, executionToken.generation)
      const reused = input.reuse ? this.reusedContributions.get(input.reuse.key) : undefined
      if (
        reused &&
        reused.session === input.session &&
        reused.revision === revision &&
        this.canContinueExecution(sessionId, executionToken)
      ) {
        return reused.contribution
      }
      const totalTokenBudget = resolveInjectionTokenBudget(
        this.memoryPort.getInjectionTokenBudget(agentId)
      )
      const injection = await this.fetchMemoryInjection({
        agentId,
        sessionId,
        query: input.query,
        signal: input.signal
      })
      input.signal?.throwIfAborted()
      if (!this.canContinueExecution(sessionId, executionToken)) {
        return EMPTY_MEMORY_PROMPT_CONTRIBUTION
      }
      const directiveDraft = this.buildDirectivePromptContribution({
        agentId,
        sessionId,
        totalTokenBudget
      })
      const memory = await this.buildMemoryPromptContribution({
        agentId,
        sessionId,
        executionToken,
        injection,
        directiveContent: directiveDraft.content,
        messageId: input.messageId,
        totalTokenBudget
      })
      if (!this.canContinueExecution(sessionId, executionToken)) {
        return EMPTY_MEMORY_PROMPT_CONTRIBUTION
      }
      const directives = await this.anchorDirectivePromptContribution({
        contribution: directiveDraft,
        sessionId,
        executionToken,
        messageId: input.messageId
      })
      if (!this.canContinueExecution(sessionId, executionToken)) {
        return EMPTY_MEMORY_PROMPT_CONTRIBUTION
      }
      const contribution: MemoryPromptContribution = { memory, directives }
      if (input.reuse) {
        this.rememberContribution({
          key: input.reuse.key,
          session: input.session,
          agentId,
          revision,
          contribution
        })
      }
      return contribution
    } catch (error) {
      console.warn(`[DeepChatAgent] memory injection skipped: ${String(error)}`)
      return EMPTY_MEMORY_PROMPT_CONTRIBUTION
    }
  }

  /**
   * Identity of what an injected contribution was built from: the agent's execution generation
   * (settings, enablement) and the read revision that every committed memory or directive
   * mutation bumps.
   */
  private contributionRevision(agentId: string, generation: number): string {
    return `${generation}\u0000${this.memoryPort.captureReadRevision(agentId)}`
  }

  private rememberContribution(input: {
    key: string
    session: MemorySessionHandle
    agentId: string
    revision: string
    contribution: MemoryPromptContribution
  }): void {
    // A transient retrieval failure or a degraded selection must not outlive its step: the next
    // tool step asks again, exactly like it did before reuse existed.
    const manifest = input.contribution.memory.manifest
    if (!manifest || manifest.degradations?.length) return
    if (!this.isCurrentSessionHandle(input.session)) return
    if (
      this.contributionRevision(
        input.agentId,
        this.memoryPort.captureExecutionToken(input.agentId).generation
      ) !== input.revision
    )
      return
    this.reusedContributions.delete(input.key)
    this.reusedContributions.set(input.key, {
      sessionId: input.session.sessionId,
      session: input.session,
      revision: input.revision,
      contribution: input.contribution
    })
    while (this.reusedContributions.size > CONTRIBUTION_REUSE_MAX_ENTRIES) {
      const oldest = this.reusedContributions.keys().next()
      if (oldest.done) return
      this.reusedContributions.delete(oldest.value)
    }
  }

  private forgetReusedContribution(key: string | undefined): void {
    if (key) this.reusedContributions.delete(key)
  }

  private clearReusedContributions(sessionId: string): void {
    for (const [key, entry] of this.reusedContributions) {
      if (entry.sessionId === sessionId) this.reusedContributions.delete(key)
    }
  }

  private isCurrentSessionHandle(handle: MemorySessionHandle): boolean {
    try {
      this.assertCurrentSessionHandle(handle)
      return true
    } catch {
      return false
    }
  }

  private async fetchMemoryInjection(input: {
    agentId: string
    sessionId: string
    query: string
    signal?: AbortSignal
  }): Promise<MemoryInjectionResult | null> {
    try {
      const injectionAbort = new AbortController()
      const deadlineResult = await withSoftDeadline(
        this.memoryPort.buildInjection(input.agentId, input.query, {
          signal: input.signal
            ? AbortSignal.any([input.signal, injectionAbort.signal])
            : injectionAbort.signal,
          scopeContext: { sessionId: input.sessionId }
        }),
        MEMORY_INJECTION_TIMEOUT_MS
      )
      if (deadlineResult.timedOut) {
        injectionAbort.abort()
        console.warn(
          `[DeepChatAgent] memory injection timed out for session=${input.sessionId}; sending without memory section`
        )
        return null
      }
      return deadlineResult.value
    } catch (error) {
      console.warn(`[DeepChatAgent] memory injection skipped: ${String(error)}`)
      return null
    }
  }

  private async buildMemoryPromptContribution(input: {
    agentId: string
    sessionId: string
    executionToken: MemoryExecutionToken
    injection: MemoryInjectionResult | null
    directiveContent: string | null
    messageId?: string | null
    totalTokenBudget: number
  }): Promise<MemoryContextContribution> {
    try {
      const assembled = buildMemoryContextWithManifest(input.injection, {
        totalTokenBudget: input.totalTokenBudget,
        directiveContent: input.directiveContent
      })
      const combinedContent = [assembled.content, input.directiveContent]
        .filter((content): content is string => Boolean(content))
        .join('\n\n')
      if (estimateTokens(combinedContent) > input.totalTokenBudget) {
        console.error(
          `[DeepChatAgent] memory contribution exceeded its budget for session=${input.sessionId}; dropping memory section`
        )
        return EMPTY_MEMORY_CONTEXT_CONTRIBUTION
      }
      let audit: MemoryAuditReceipt = { entryId: null }
      if (assembled.manifest) {
        if (assembled.manifest.degradations?.length) {
          console.info(
            `[DeepChatAgent] memory injection degraded for session=${input.sessionId} causes=${assembled.manifest.degradations.join(',')}`
          )
        }
        if (this.canContinueExecution(input.sessionId, input.executionToken)) {
          this.recordInjectionAccess(
            input.agentId,
            input.sessionId,
            assembled.manifest.selected,
            input.messageId
          )
        }
        if (this.canContinueExecution(input.sessionId, input.executionToken)) {
          try {
            audit = await this.deps.audit({
              sessionId: input.sessionId,
              name: 'memory/view_assembled',
              state: assembled.manifest as unknown as Record<string, unknown>,
              meta: input.messageId ? { messageId: input.messageId } : undefined
            })
          } catch (error) {
            console.warn(`[DeepChatAgent] memory view anchor skipped: ${String(error)}`)
          }
        }
      }
      return {
        content: assembled.content,
        manifest: assembled.manifest,
        anchorEntryId: audit.entryId,
        ...(audit.timeline ? { timeline: audit.timeline } : {})
      }
    } catch (error) {
      console.warn(`[DeepChatAgent] memory injection skipped: ${String(error)}`)
      return EMPTY_MEMORY_CONTEXT_CONTRIBUTION
    }
  }

  private buildDirectivePromptContribution(input: {
    agentId: string
    sessionId: string
    totalTokenBudget: number
  }): DirectiveContextContribution {
    try {
      const assembled = this.memoryPort.buildDirectiveContribution(
        input.agentId,
        input.totalTokenBudget
      )
      if (
        assembled.content &&
        estimateTokens(assembled.content) >
          Math.min(input.totalTokenBudget, DIRECTIVE_TOKEN_CEILING)
      ) {
        console.error(
          `[DeepChatAgent] directive contribution exceeded its budget for session=${input.sessionId}; dropping directive section`
        )
        return EMPTY_DIRECTIVE_CONTEXT_CONTRIBUTION
      }
      return {
        content: assembled.content,
        manifest: assembled.manifest,
        anchorEntryId: null
      }
    } catch (error) {
      console.warn(`[DeepChatAgent] directive contribution skipped: ${String(error)}`)
      return EMPTY_DIRECTIVE_CONTEXT_CONTRIBUTION
    }
  }

  private async anchorDirectivePromptContribution(input: {
    contribution: DirectiveContextContribution
    sessionId: string
    executionToken: MemoryExecutionToken
    messageId?: string | null
  }): Promise<DirectiveContextContribution> {
    if (!input.contribution.manifest) return input.contribution
    if (!this.canContinueExecution(input.sessionId, input.executionToken)) {
      return EMPTY_DIRECTIVE_CONTEXT_CONTRIBUTION
    }
    try {
      const audit = await this.deps.audit({
        sessionId: input.sessionId,
        name: 'memory/directive_view_assembled',
        state: input.contribution.manifest as unknown as Record<string, unknown>,
        meta: input.messageId ? { messageId: input.messageId } : undefined
      })
      return {
        ...input.contribution,
        anchorEntryId: audit.entryId,
        ...(audit.timeline ? { timeline: audit.timeline } : {})
      }
    } catch (error) {
      console.warn(`[DeepChatAgent] directive view anchor skipped: ${String(error)}`)
      return input.contribution
    }
  }

  recordInjectionAccess(
    agentId: string,
    sessionId: string,
    selected: Array<{ id: string }>,
    messageId?: string | null
  ): void {
    if (selected.length === 0) return
    const selectedIds = [...new Set(selected.map((item) => item.id).filter(Boolean))]
    if (!selectedIds.length) return

    let idsToRecord = selectedIds
    let seen: Set<string> | undefined
    if (messageId) {
      const now = Date.now()
      this.pruneInjectionAccessForSession(sessionId, now)
      const key = this.injectionAccessKey(sessionId, messageId)
      let entry = this.injectionAccessByTurn.get(key)
      if (!entry) {
        entry = { ids: new Set(), touchedAt: now }
        this.injectionAccessByTurn.set(key, entry)
        this.pruneInjectionAccessForSession(sessionId, now)
      } else {
        entry.touchedAt = now
      }
      seen = entry.ids
      idsToRecord = selectedIds.filter((id) => !seen?.has(id))
      if (!idsToRecord.length) return
    }

    try {
      this.memoryPort.recordInjectionAccess(agentId, idsToRecord)
      if (seen) {
        for (const id of idsToRecord) seen.add(id)
      }
    } catch (error) {
      console.warn(`[DeepChatAgent] memory access accounting skipped: ${String(error)}`)
    }
  }

  afterTurnSettled(input: Parameters<MemoryIngestionObserver['afterTurnSettled']>[0]): void {
    if (!this.acceptingIngestion || input.outcome.kind === 'thrown') return
    const shouldExtract =
      input.origin === 'initial'
        ? input.outcome.status === 'completed'
        : input.outcome.status === 'completed' || input.outcome.status === 'aborted'
    if (!shouldExtract) return

    try {
      this.assertCurrentSessionHandle(input.session)
      this.enqueueFallbackExtraction(input.session.sessionId)
    } catch (error) {
      console.warn(`[DeepChatAgent] memory turn ingestion skipped: ${String(error)}`)
    }
  }

  afterCompactionApplyReturned(
    input: Parameters<MemoryIngestionObserver['afterCompactionApplyReturned']>[0]
  ): void {
    if (!this.acceptingIngestion) return
    try {
      this.assertCurrentSessionHandle(input.session)
      const sessionId = input.session.sessionId
      if (!this.isIngestionEnabled(sessionId)) return
      const toOrderSeq = Math.max(1, input.targetCursorOrderSeq)
      this.enqueueSessionExtraction(sessionId, async (epoch, executionToken) => {
        if (!this.isSessionEpochCurrent(sessionId, epoch)) return
        const cursor = this.deps.getMemoryCursorOrderSeq(sessionId) ?? 0
        const window = await this.extractionWindow(sessionId, cursor, toOrderSeq)
        if (!window || window.visibleTextChars <= 0) return
        await this.runExtractionChunks(
          sessionId,
          { chunks: window.chunks, reason: 'compaction' },
          epoch,
          executionToken
        )
      })
    } catch (error) {
      console.warn(`[DeepChatAgent] memory compaction ingestion skipped: ${String(error)}`)
    }
  }

  async drainAndFence(): Promise<MemoryIngestionDrainOutcome> {
    if (!this.acceptingIngestion) {
      return await this.waitForExtractionDrain()
    }

    this.acceptingIngestion = false
    this.ingestionAdmissionGeneration += 1
    const activeSessionIds = new Set([
      ...this.extractionChains.keys(),
      ...[...this.extractionQueue.values()].map((entry) => entry.sessionId)
    ])
    for (const sessionId of activeSessionIds) this.bumpSessionEpoch(sessionId)
    return await this.waitForExtractionDrain()
  }

  resumeIngestion(): void {
    this.ingestionAdmissionGeneration += 1
    this.acceptingIngestion = true
  }

  enqueueSessionExtraction(
    sessionId: string,
    task: (epoch: number, executionToken: MemoryExecutionToken) => Promise<void>,
    expectedEpoch?: number,
    expectedExecutionToken?: MemoryExecutionToken
  ): void {
    if (!this.acceptingIngestion || this.agentReassignmentDepthBySession.has(sessionId)) {
      return
    }
    const admissionEpoch = this.ensureSessionEpoch(sessionId)
    if (expectedEpoch !== undefined && admissionEpoch !== expectedEpoch) return
    const agentId = this.resolveSessionAgentId(sessionId)
    const executionToken = expectedExecutionToken ?? this.memoryPort.captureExecutionToken(agentId)
    if (
      executionToken.agentId !== agentId ||
      !this.memoryPort.canContinueExecution(executionToken)
    ) {
      return
    }
    const admissionGeneration = this.ingestionAdmissionGeneration
    const queueId = ++this.nextExtractionQueueId
    this.extractionQueue.set(queueId, { sessionId, queuedAt: Date.now() })
    this.observeExtractionQueue()
    const previous = this.extractionChains.get(sessionId) ?? Promise.resolve()
    const runTask = async () => {
      try {
        if (admissionGeneration !== this.ingestionAdmissionGeneration) return
        if (!this.canContinueExecution(sessionId, executionToken)) return
        if (!this.isSessionEpochCurrent(sessionId, admissionEpoch)) return
        await task(admissionEpoch, executionToken)
      } finally {
        this.extractionQueue.delete(queueId)
        this.observeExtractionQueue()
      }
    }
    const next = previous.then(runTask, runTask).catch((error) => {
      console.warn(`[DeepChatAgent] memory extraction chain error: ${String(error)}`)
    })
    this.extractionChains.set(sessionId, next)
    void next.finally(() => {
      if (this.extractionChains.get(sessionId) === next) {
        this.extractionChains.delete(sessionId)
        this.extractionCancellation.delete(sessionId)
        if (!this.runtimeState(sessionId)) {
          this.extractionEpochs.delete(sessionId)
        }
      }
    })
  }

  async waitForSession(sessionId: string): Promise<void> {
    while (true) {
      const chain = this.extractionChains.get(sessionId)
      if (!chain) return
      await chain
      await Promise.resolve()
    }
  }

  async runExtractionChunks(
    sessionId: string,
    options: {
      chunks: readonly MemoryExtractionChunk[]
      reason: 'compaction' | 'fallback'
    },
    epoch: number,
    executionToken: MemoryExecutionToken
  ): Promise<void> {
    try {
      const agentId = executionToken.agentId
      if (!this.canContinueExecution(sessionId, executionToken)) return
      const state = this.runtimeState(sessionId)
      if (!state || !this.isSessionEpochCurrent(sessionId, epoch)) return

      const currentTaskChunks = options.chunks.slice(0, MEMORY_EXTRACTION_CHUNKS_PER_QUEUE_TASK)
      for (const chunk of currentTaskChunks) {
        if (!this.canContinueExecution(sessionId, executionToken)) return
        if (!this.isSessionEpochCurrent(sessionId, epoch)) return
        const cursor = this.deps.getMemoryCursorOrderSeq(sessionId) ?? 0
        if (chunk.coveredThroughOrderSeq <= cursor) continue

        let cancellation = this.extractionCancellation.get(sessionId)
        if (!cancellation || cancellation.epoch !== epoch) {
          cancellation = { epoch, controller: new AbortController() }
          this.extractionCancellation.set(sessionId, cancellation)
        }
        const result = await this.memoryPort.extractAndStore({
          signal: cancellation.controller.signal,
          agentId,
          spanText: chunk.text,
          model: { providerId: state.providerId, modelId: state.modelId },
          sourceSession: sessionId,
          sourceEntryIds: chunk.sourceEntryIds,
          evidence: chunk.evidence
        })
        if (!result.ok || !this.canContinueExecution(sessionId, executionToken)) return
        if (!this.isSessionEpochCurrent(sessionId, epoch)) return

        if (chunk.cursorCommitOrderSeq !== null) {
          this.deps.updateMemoryCursorOrderSeq(sessionId, chunk.cursorCommitOrderSeq)
        }
        if (result.createdIds.length > 0) {
          await this.deps.audit({
            sessionId,
            name: 'memory/extract',
            state: {
              memoryIds: result.createdIds,
              count: result.createdIds.length,
              reason: options.reason,
              sourceEntryIds: chunk.sourceEntryIds,
              coveredThroughOrderSeq: chunk.coveredThroughOrderSeq,
              cursorCommitOrderSeq: chunk.cursorCommitOrderSeq,
              fragments: chunk.fragments
            }
          })
        }
      }

      const remaining = options.chunks.slice(MEMORY_EXTRACTION_CHUNKS_PER_QUEUE_TASK)
      if (
        remaining.length > 0 &&
        this.canContinueExecution(sessionId, executionToken) &&
        this.isSessionEpochCurrent(sessionId, epoch)
      ) {
        this.enqueueSessionExtraction(
          sessionId,
          async (continuationEpoch, continuationExecutionToken) => {
            await this.runExtractionChunks(
              sessionId,
              { chunks: remaining, reason: options.reason },
              continuationEpoch,
              continuationExecutionToken
            )
          },
          epoch,
          executionToken
        )
      }
    } catch (error) {
      console.warn(`[DeepChatAgent] memory extraction skipped: ${String(error)}`)
    }
  }

  buildExtractionWindow(
    sessionId: string,
    fromOrderSeqExclusive: number,
    toOrderSeqInclusive: number
  ): MemoryAdmissionWindow | null {
    if (toOrderSeqInclusive <= fromOrderSeqExclusive) return null
    const ingestionRange = this.listIngestionRange(
      sessionId,
      fromOrderSeqExclusive,
      toOrderSeqInclusive
    )
    if (!ingestionRange || ingestionRange.rows.length === 0) return null

    return this.buildSourceWindow(ingestionRange)
  }

  private async extractionWindow(
    sessionId: string,
    from: number,
    to: number
  ): Promise<MemoryAdmissionWindow | null> {
    if (!this.deps.readIngestionRange) return this.buildExtractionWindow(sessionId, from, to)
    if (to <= from) return null
    const range = await this.deps.readIngestionRange(sessionId, from, to)
    return range.rows.length ? this.buildSourceWindow(range) : null
  }

  private buildSourceWindow(ingestionRange: MemorySourceRange): MemoryAdmissionWindow {
    const selected = ingestionRange.rows.map((row) => ({
      orderSeq: row.orderSeq,
      entryId: row.entryId,
      role: row.role,
      content: row.content
    }))
    const messages: MemoryExtractionMessage[] = []
    for (const entry of selected) {
      const text = this.extractPlainText(entry)
      if (!text) continue
      messages.push({
        orderSeq: entry.orderSeq,
        entryId: entry.entryId,
        role: entry.role,
        text
      })
    }
    const chunks = buildMemoryExtractionChunks(messages)
    const selectedTailOrderSeq = selected.at(-1)?.orderSeq
    const lastChunk = chunks.at(-1)
    if (lastChunk && selectedTailOrderSeq !== undefined && ingestionRange.cursorCommitAllowed) {
      lastChunk.cursorCommitOrderSeq = selectedTailOrderSeq
      lastChunk.coveredThroughOrderSeq = selectedTailOrderSeq
    }
    if (!ingestionRange.cursorCommitAllowed) {
      chunks.forEach((chunk) => {
        chunk.cursorCommitOrderSeq = null
      })
    }
    return {
      chunks,
      hadToolUse: ingestionRange.rows.some((row) => row.hadToolUse),
      visibleTextChars: chunks.reduce((total, chunk) => total + chunk.text.length, 0)
    }
  }

  getLatestUserQuery(sessionId: string): string {
    const tailOrderSeq = this.deps.getNextMessageOrderSeq(sessionId) - 1
    if (tailOrderSeq < 0) return ''
    const records = this.deps.getMessagesUpToOrderSeq(sessionId, tailOrderSeq)
    for (let index = records.length - 1; index >= 0; index -= 1) {
      if (records[index].role === 'user') return this.extractPlainText(records[index])
    }
    return ''
  }

  ensureSessionEpoch(sessionId: string): number {
    if (!this.extractionEpochs.has(sessionId)) this.extractionEpochs.set(sessionId, 0)
    return this.extractionEpochs.get(sessionId) ?? 0
  }

  bumpSessionEpoch(sessionId: string): void {
    this.extractionCancellation
      .get(sessionId)
      ?.controller.abort(new Error('Memory session scope changed'))
    this.extractionCancellation.delete(sessionId)
    this.extractionEpochs.set(sessionId, (this.extractionEpochs.get(sessionId) ?? 0) + 1)
    this.clearReusedContributions(sessionId)
  }

  isSessionEpochCurrent(sessionId: string, epoch: number): boolean {
    return this.extractionEpochs.get(sessionId) === epoch
  }

  private observeExtractionQueue(): void {
    const oldestQueuedAt = this.extractionQueue.values().next().value?.queuedAt ?? null
    this.memoryPort.observeExtractionQueue?.(this.extractionQueue.size, oldestQueuedAt)
  }

  private async waitForExtractionDrain(): Promise<MemoryIngestionDrainOutcome> {
    const drain = Promise.allSettled(this.extractionChains.values())
    let timer: ReturnType<typeof setTimeout> | undefined
    const timedOut = await Promise.race([
      drain.then(() => false),
      new Promise<true>((resolve) => {
        timer = setTimeout(() => resolve(true), MEMORY_INGESTION_DRAIN_TIMEOUT_MS)
        if (typeof timer.unref === 'function') timer.unref()
      })
    ])
    if (timer) clearTimeout(timer)
    return {
      timedOut,
      pendingSessions: timedOut ? [...this.extractionChains.keys()].sort() : []
    }
  }

  private enqueueFallbackExtraction(sessionId: string): void {
    if (!this.isIngestionEnabled(sessionId)) return

    this.enqueueSessionExtraction(sessionId, async (epoch, executionToken) => {
      if (!this.isSessionEpochCurrent(sessionId, epoch)) return
      const tailOrderSeq = this.deps.getNextMessageOrderSeq(sessionId) - 1
      const cursor = this.deps.getMemoryCursorOrderSeq(sessionId) ?? 0
      if (tailOrderSeq <= cursor) return
      const window = await this.extractionWindow(sessionId, cursor, tailOrderSeq)
      if (!window || window.visibleTextChars <= 0) return
      const delta = tailOrderSeq - cursor
      const admit =
        window.hadToolUse ||
        delta >= MEMORY_FALLBACK_MIN_DELTA ||
        (delta >= 2 && window.visibleTextChars >= MEMORY_MIN_AGENTIC_TEXT_CHARS)
      if (!admit) return
      await this.runExtractionChunks(
        sessionId,
        { chunks: window.chunks, reason: 'fallback' },
        epoch,
        executionToken
      )
    })
  }

  private canContinueExecution(sessionId: string, executionToken: MemoryExecutionToken): boolean {
    const agentId = this.resolveSessionAgentId(sessionId)
    return (
      agentId === executionToken.agentId && this.memoryPort.canContinueExecution(executionToken)
    )
  }

  private isIngestionEnabled(sessionId: string): boolean {
    if (this.deps.identity.getSessionKind(sessionId) === 'subagent') return false
    return this.memoryPort.isEnabled(this.resolveSessionAgentId(sessionId))
  }

  private resolveSessionAgentId(sessionId: string): string {
    return this.deps.identity.getAgentId(sessionId) ?? BUILTIN_DEEPCHAT_AGENT_ID
  }

  private injectionAccessKey(sessionId: string, messageId: string): string {
    return `${sessionId}\u0000${messageId}`
  }

  private clearInjectionAccessForSession(sessionId: string): void {
    const prefix = `${sessionId}\u0000`
    for (const key of this.injectionAccessByTurn.keys()) {
      if (key.startsWith(prefix)) this.injectionAccessByTurn.delete(key)
    }
  }

  private pruneInjectionAccessForSession(sessionId: string, now: number = Date.now()): void {
    const prefix = `${sessionId}\u0000`
    const entries: Array<{ key: string; touchedAt: number }> = []
    for (const [key, entry] of this.injectionAccessByTurn) {
      if (!key.startsWith(prefix)) continue
      if (now - entry.touchedAt > MEMORY_INJECTION_ACCESS_TURN_TTL_MS) {
        this.injectionAccessByTurn.delete(key)
        continue
      }
      entries.push({ key, touchedAt: entry.touchedAt })
    }
    if (entries.length <= MEMORY_INJECTION_ACCESS_MAX_TURNS_PER_SESSION) return
    entries.sort(
      (left, right) => left.touchedAt - right.touchedAt || left.key.localeCompare(right.key)
    )
    for (const entry of entries.slice(
      0,
      entries.length - MEMORY_INJECTION_ACCESS_MAX_TURNS_PER_SESSION
    )) {
      this.injectionAccessByTurn.delete(entry.key)
    }
  }

  private requireLegacyReader(): TapeNonContextEntryReader {
    if (!this.deps.tapeReader) throw new Error('Legacy memory source is unavailable')
    return this.deps.tapeReader
  }

  private listIngestionRange(
    sessionId: string,
    fromOrderSeqExclusive: number,
    toOrderSeqInclusive: number
  ): { rows: MemoryIngestionMessage[]; cursorCommitAllowed: boolean } | null {
    const projection = this.deps.getIngestionProjection?.()
    if (
      !projection ||
      typeof projection.readCurrentRange !== 'function' ||
      typeof projection.replaceSession !== 'function' ||
      typeof projection.invalidateSession !== 'function'
    ) {
      return this.buildFullTapeIngestionRange(
        sessionId,
        fromOrderSeqExclusive,
        toOrderSeqInclusive,
        false
      )
    }
    if (this.isIngestionProjectionCoolingDown(sessionId)) return null

    try {
      const current = projection.readCurrentRange(
        sessionId,
        fromOrderSeqExclusive,
        toOrderSeqInclusive
      )
      if (current.current) {
        this.ingestionProjectionRetryAfter.delete(sessionId)
        return { rows: current.rows, cursorCommitAllowed: true }
      }
      return this.rebuildIngestionRange(
        sessionId,
        fromOrderSeqExclusive,
        toOrderSeqInclusive,
        current.maxEntryId,
        projection
      )
    } catch (error) {
      this.recordIngestionProjectionFailure(sessionId)
      try {
        projection.invalidateSession(sessionId)
      } catch {}
      console.warn(
        `[DeepChatAgent] memory ingestion projection unavailable; falling back to Tape: ${String(error)}`
      )
      return this.buildFullTapeIngestionRange(
        sessionId,
        fromOrderSeqExclusive,
        toOrderSeqInclusive,
        false
      )
    }
  }

  private rebuildIngestionRange(
    sessionId: string,
    fromOrderSeqExclusive: number,
    toOrderSeqInclusive: number,
    maxEntryId: number,
    projection: MemoryIngestionProjection
  ): { rows: MemoryIngestionMessage[]; cursorCommitAllowed: boolean } {
    const view = buildEffectiveTapeView(this.requireLegacyReader().getBySession(sessionId))
    const projectionRows = this.projectionRowsFromEffectiveView(sessionId, view)
    try {
      projection.replaceSession(sessionId, projectionRows, maxEntryId)
      this.ingestionProjectionRetryAfter.delete(sessionId)
      return {
        rows: this.filterIngestionRange(projectionRows, fromOrderSeqExclusive, toOrderSeqInclusive),
        cursorCommitAllowed: true
      }
    } catch (error) {
      this.recordIngestionProjectionFailure(sessionId)
      try {
        projection.invalidateSession(sessionId)
      } catch {}
      console.warn(
        `[DeepChatAgent] memory ingestion projection rebuild failed; using Tape without cursor commit: ${String(error)}`
      )
      return {
        rows: this.filterIngestionRange(projectionRows, fromOrderSeqExclusive, toOrderSeqInclusive),
        cursorCommitAllowed: false
      }
    }
  }

  private isIngestionProjectionCoolingDown(sessionId: string): boolean {
    const retryAfter = this.ingestionProjectionRetryAfter.get(sessionId)
    if (retryAfter === undefined) return false
    if (Date.now() < retryAfter) return true
    this.ingestionProjectionRetryAfter.delete(sessionId)
    return false
  }

  private recordIngestionProjectionFailure(sessionId: string): void {
    if (this.ingestionProjectionRetryAfter.has(sessionId)) {
      this.ingestionProjectionRetryAfter.delete(sessionId)
    } else if (
      this.ingestionProjectionRetryAfter.size >= MEMORY_INGESTION_PROJECTION_FAILURE_CACHE_LIMIT
    ) {
      const oldestSessionId = this.ingestionProjectionRetryAfter.keys().next().value
      if (oldestSessionId !== undefined) this.ingestionProjectionRetryAfter.delete(oldestSessionId)
    }
    this.ingestionProjectionRetryAfter.set(
      sessionId,
      Date.now() + MEMORY_INGESTION_PROJECTION_RETRY_COOLDOWN_MS
    )
  }

  private buildFullTapeIngestionRange(
    sessionId: string,
    fromOrderSeqExclusive: number,
    toOrderSeqInclusive: number,
    cursorCommitAllowed: boolean
  ): { rows: MemoryIngestionMessage[]; cursorCommitAllowed: boolean } | null {
    try {
      const view = buildEffectiveTapeView(this.requireLegacyReader().getBySession(sessionId))
      const rows = this.projectionRowsFromEffectiveView(sessionId, view)
      return {
        rows: this.filterIngestionRange(rows, fromOrderSeqExclusive, toOrderSeqInclusive),
        cursorCommitAllowed
      }
    } catch (error) {
      console.warn(`[DeepChatAgent] authoritative Tape fallback failed: ${String(error)}`)
      return null
    }
  }

  private projectionRowsFromEffectiveView(
    sessionId: string,
    view: ReturnType<typeof buildEffectiveTapeView>
  ): MemoryIngestionMessage[] {
    const messageIdsWithToolUse = new Set<string>()
    for (const row of view.rows) {
      const messageId = this.readToolCallMessageId(row)
      if (messageId) messageIdsWithToolUse.add(messageId)
    }
    return view.messageEntries.flatMap((entry) => {
      if (entry.record.status !== 'sent' && entry.record.status !== 'error') {
        throw new Error('Effective Tape view exposed a pending message during rebuild.')
      }
      if (isRetiredWorkflowResultMessageMetadata(entry.record.metadata)) {
        return []
      }
      return [
        {
          sessionId,
          messageId: entry.record.id,
          orderSeq: entry.record.orderSeq,
          entryId: entry.entryId,
          role: entry.record.role,
          content: entry.record.content,
          status: entry.record.status,
          hadToolUse: messageIdsWithToolUse.has(entry.record.id)
        }
      ]
    })
  }

  private filterIngestionRange(
    rows: readonly MemoryIngestionMessage[],
    fromOrderSeqExclusive: number,
    toOrderSeqInclusive: number
  ): MemoryIngestionMessage[] {
    return rows.filter(
      (row) => row.orderSeq > fromOrderSeqExclusive && row.orderSeq <= toOrderSeqInclusive
    )
  }

  private readToolCallMessageId(row: DeepChatTapeEntryRow): string | null {
    if (row.kind !== 'tool_call') return null
    try {
      const payload = JSON.parse(row.payload_json) as { messageId?: unknown }
      return typeof payload.messageId === 'string' && payload.messageId.length > 0
        ? payload.messageId
        : null
    } catch {
      return null
    }
  }

  private extractPlainText(record: Pick<ChatMessageRecord, 'role' | 'content'>): string {
    try {
      const parsed = JSON.parse(record.content) as unknown
      if (typeof parsed === 'string') return parsed.trim()
      if (record.role === 'user') {
        const text = (parsed as { text?: unknown })?.text
        return typeof text === 'string' ? text.trim() : ''
      }
      if (Array.isArray(parsed)) {
        return parsed
          .map((block) => {
            const value = block as { type?: string; content?: unknown }
            return value?.type === 'content' && typeof value.content === 'string'
              ? value.content
              : ''
          })
          .filter(Boolean)
          .join(' ')
          .trim()
      }
      return ''
    } catch {
      return record.content.trim()
    }
  }
}
