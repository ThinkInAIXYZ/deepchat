import type { ChatMessageRecord } from '@shared/types/agent-interface'
import type { MCPToolDefinition } from '@shared/types/core/mcp'
import type {
  DeepChatTapeSkillContext,
  DeepChatTapeViewManifest,
  DeepChatTapeViewManifestRecord
} from '@shared/types/tape-view-manifest'
import type { DeepChatNestedExecutionAudit } from '@shared/types/execution-journal-audit'
import type { DeepChatTapeEntryRow, TapeAnchorAppendInput } from '../domain/entry'
import type {
  TapeEntryRef,
  TapeMessageReplacementOptions,
  TapeToolFactInput
} from '../domain/facts'
import type {
  TapeProviderAttemptInput,
  TapeProviderAttemptRecord,
  TapeProviderContextPressureRecord
} from '../domain/providerAttempt'
import type {
  TapeCompactionModelCallEvent,
  TapeCompactionModelCallInput,
  TapeCompactionModelCallReceipt
} from '../domain/compactionUsage'
import type {
  TapeSkillMaterializationInput,
  TapeSkillMaterializationRef,
  TapeSkillMaterializationReceipt
} from '../domain/skillMaterialization'
import type {
  TapeRuntimeSkillViewContextReceipt,
  TapeRuntimeSkillViewRecoveryInput,
  TapeSkillViewResultFactInput,
  TapeSkillViewResultFactReceipt
} from '../domain/skillContext'
import type {
  CommitExecutionDispatchInput,
  CommitExecutionRunStartedInput,
  CommitExecutionRunTerminalInput,
  CommitExecutionToolOutcomeInput,
  CommitNestedExecutionDispatchInput,
  CommitNestedExecutionToolOutcomeInput,
  ExecutionJournalCommitReceipt,
  ExecutionRecoveryReport
} from '../domain/executionJournal'
import type {
  ExportTapeInspectorSupportFactsInput,
  ExportTapeInspectorSupportFactsOutput,
  GetTapeInspectorRecordDetailInput,
  GetTapeInspectorRecordDetailOutput,
  ListTapeInspectorPageInput,
  ListTapeInspectorPageOutput,
  ResolveTapeInspectorEvidenceEntriesInput,
  ResolveTapeInspectorEvidenceEntriesOutput,
  TapeInspectorHead
} from '@shared/types/tape-inspector'
import type {
  CreateTapeProgrammaticToolSurfaceFactInput,
  CreateTapeToolCatalogFactInput,
  CreateTapeToolSurfaceFactInput,
  TapeToolCatalogFactReference,
  TapeToolResultFactReference,
  TapeToolSurfaceFact
} from '../domain/toolSurfaceFacts'

export type TapeMigrationState = 'none' | 'ready'

export type TapeBackfillResult = {
  sessionId: string
  migrationState: TapeMigrationState
  messageCount: number
  maxOrderSeq: number
  appendedFactCount: number
  historyRecords: ChatMessageRecord[]
}

export interface TapeProjectionCursor {
  tapeIncarnationId: string
  maxEntryId: number
}

export interface TapeTranscriptProjection {
  getMessages(sessionId: string): ChatMessageRecord[]
  readProjectionCursor(sessionId: string): TapeProjectionCursor | null
  writeProjectionCursor(sessionId: string, cursor: TapeProjectionCursor): void
  applyTapeEntries(rows: readonly DeepChatTapeEntryRow[]): void
}

export interface TapeReconciliationPort {
  ensureSessionTapeReady(
    sessionId: string,
    transcript: TapeTranscriptProjection
  ): TapeBackfillResult
}

export interface TapeProjectionHeadReader {
  getProjectionHead(sessionId: string): TapeProjectionCursor | null
}

export interface TapeSessionReferenceReader {
  getSessionReferenceIdentity(sessionId: string): string | null
  getProjectedMessageRevision(sessionId: string, messageId: string): number | null
}

export type TapeViewManifestAssemblySources = {
  latestEntryId: number
  anchorEntryIds: number[]
  reconstructionAnchorEntryIds: number[]
  reconstructionAnchorEntryId: number | null
  entryIdByMessageId: Map<string, number>
  messageContentHashByMessageId: Map<string, string>
  toolCallEntryIdByToolId: Map<string, number>
  toolResultEntryIdByToolId: Map<string, number>
}

export interface TapeViewManifestReader {
  getViewManifestSourceMaps(sessionId: string, messageId?: string): TapeViewManifestAssemblySources
  listViewManifestsByMessage(sessionId: string, messageId: string): DeepChatTapeViewManifestRecord[]
  listViewManifestsByMessageRequest(
    sessionId: string,
    messageId: string,
    requestSeq: number
  ): DeepChatTapeViewManifestRecord[]
}

export interface TapeExecutionViewManifestReader {
  getViewManifestByExecutionBinding(input: {
    sessionId: string
    runId: string
    requestSeq: number
  }): DeepChatTapeViewManifestRecord | null
}

export interface TapeSkillRequestAuthorityBinding {
  readonly sessionId: string
  readonly messageId: string
  readonly runId: string
  readonly requestSeq: number
  readonly manifestHash: string
  readonly tapeIncarnationId: string
  readonly promptHash: string
  readonly toolDefinitionsHash: string
  readonly skillContexts: readonly DeepChatTapeSkillContext[]
}

export interface TapeSkillRequestAuthorityReader {
  assertSkillRequestAuthority(input: TapeSkillRequestAuthorityBinding): void
}

export interface TapeRunViewManifestReader {
  getLatestViewManifestByRunBinding(input: {
    sessionId: string
    messageId: string
    runId: string
  }): DeepChatTapeViewManifestRecord | null
}

export interface TapeEffectiveUserMessageSourceReader {
  getEffectiveUserMessageSourceEntryId(sessionId: string, messageId: string): number | null
}

export interface TapeViewManifestWriter {
  appendViewManifest(manifest: DeepChatTapeViewManifest): void
}

export interface CommitTapeToolSurfaceViewInput {
  readonly manifest: DeepChatTapeViewManifest
  readonly activeToolDefinitions: readonly MCPToolDefinition[]
  readonly catalog: CreateTapeToolCatalogFactInput
  readonly surface: Omit<CreateTapeToolSurfaceFactInput, 'manifestHash' | 'catalog'>
  readonly programmaticSurface: Omit<
    CreateTapeProgrammaticToolSurfaceFactInput,
    'manifestHash' | 'catalog' | 'contractBearing'
  > | null
}

export interface TapeToolSurfaceViewCommitReceipt {
  readonly tapeIncarnationId: string
  readonly manifest: {
    readonly sessionId: string
    readonly entryId: number
    readonly manifestHash: string
    readonly created: boolean
  }
  readonly catalog: TapeToolCatalogFactReference & { readonly created: boolean }
  readonly surface: {
    readonly sessionId: string
    readonly tapeIncarnationId: string
    readonly entryId: number
    readonly surfaceHash: string
    readonly created: boolean
  }
  readonly programmaticSurface: {
    readonly sessionId: string
    readonly tapeIncarnationId: string
    readonly entryId: number
    readonly capabilityHash: string
    readonly programmaticSurfaceHash: string
    readonly factHash: string
    readonly created: boolean
  } | null
}

export interface TapeToolSurfaceViewWriter {
  commitToolSurfaceView(input: CommitTapeToolSurfaceViewInput): TapeToolSurfaceViewCommitReceipt
}

export interface TapeToolSurfaceFactRecord {
  readonly entryId: number
  readonly fact: TapeToolSurfaceFact
}

export interface TapeToolSurfaceViewReader {
  listToolSurfaceFactsByMessage(sessionId: string, messageId: string): TapeToolSurfaceFactRecord[]
  listToolSurfaceFactsByMessageRequest(
    sessionId: string,
    messageId: string,
    requestSeq: number
  ): TapeToolSurfaceFactRecord[]
}

export interface TapeToolFactAppendReceipt extends TapeEntryRef {
  readonly toolResult: TapeToolResultFactReference | null
}

export interface TapeToolFactWriter {
  appendToolFact(input: TapeToolFactInput): Promise<TapeToolFactAppendReceipt>
}

export interface TapeIncarnationReader {
  getTapeIncarnationId(sessionId: string): string
}

export interface TapeSkillViewResultFactWriter {
  appendSkillViewResultFact(input: TapeSkillViewResultFactInput): TapeSkillViewResultFactReceipt
}

export interface TapeRuntimeSkillViewContextReader {
  recoverRuntimeSkillViewContexts(
    input: TapeRuntimeSkillViewRecoveryInput
  ): TapeRuntimeSkillViewContextReceipt[]
}

export interface TapeSkillMaterializationWriter {
  materializeSkillContexts(
    inputs: readonly TapeSkillMaterializationInput[]
  ): TapeSkillMaterializationReceipt[]
}

export interface TapeSkillMaterializationReader {
  readSkillMaterialization(ref: TapeSkillMaterializationRef): TapeSkillMaterializationReceipt
}

export interface TapeProviderAttemptWriter {
  appendProviderAttempt(input: TapeProviderAttemptInput): void
}

export interface TapeProviderAttemptReader {
  getMaxProviderAttemptRequestSeq(sessionId: string, messageId: string): number
  getPendingProviderContextPressure(
    sessionId: string,
    providerId: string,
    modelId: string
  ): TapeProviderContextPressureRecord | null
}

export interface TapeCompactionModelCallWriter {
  appendCompactionModelCall(input: TapeCompactionModelCallInput): TapeCompactionModelCallReceipt
}

export interface TapeCompactionModelCallCandidate {
  sessionId: string
  entryId: number
  event: TapeCompactionModelCallEvent | null
}

export interface TapeCompactionModelCallReader {
  listCompactionModelCallsPage(
    cursor: { sessionId: string; entryId: number } | null,
    limit: number
  ): TapeCompactionModelCallCandidate[]
}

export interface ExecutionJournalWriter {
  commitRunStarted(input: CommitExecutionRunStartedInput): ExecutionJournalCommitReceipt
  commitDispatch(input: CommitExecutionDispatchInput): ExecutionJournalCommitReceipt
  commitToolOutcome(input: CommitExecutionToolOutcomeInput): ExecutionJournalCommitReceipt
  commitRunTerminal(input: CommitExecutionRunTerminalInput): ExecutionJournalCommitReceipt
}

export interface NestedExecutionJournalWriter {
  commitNestedDispatch(input: CommitNestedExecutionDispatchInput): ExecutionJournalCommitReceipt
  commitNestedToolOutcome(
    input: CommitNestedExecutionToolOutcomeInput
  ): ExecutionJournalCommitReceipt
}

export interface ExecutionJournalRecoveryReader {
  classifyRecoveryCandidates(): ExecutionRecoveryReport[]
  hasAnyCommittedDispatchForMessageToolCall(
    sessionId: string,
    messageId: string,
    providerToolCallId: string
  ): boolean
}

export interface ExecutionJournalAuditReader {
  listNestedExecutionAuditForMessage(
    sessionId: string,
    messageId: string
  ): DeepChatNestedExecutionAudit
  listMessageIdsWithNestedExecutionAudit(
    sessionId: string,
    messageIds: readonly string[]
  ): readonly string[]
}

export interface DeepChatLoopTapePort
  extends
    TapeReconciliationPort,
    TapeViewManifestReader,
    TapeExecutionViewManifestReader,
    TapeSkillRequestAuthorityReader,
    TapeViewManifestWriter,
    TapeToolSurfaceViewWriter,
    TapeToolFactWriter,
    TapeIncarnationReader,
    TapeSkillViewResultFactWriter,
    TapeRuntimeSkillViewContextReader,
    TapeProviderAttemptWriter,
    TapeProviderAttemptReader,
    ExecutionJournalWriter,
    NestedExecutionJournalWriter {}

export interface TapeMessageFactWriter {
  appendMessageRecord(record: ChatMessageRecord): number
  appendMessageReplacement(
    record: ChatMessageRecord,
    options: TapeMessageReplacementOptions
  ): number
  appendMessageRetraction(record: ChatMessageRecord, reason: string): number
}

export interface TapeNonContextEntryReader {
  getBySession(sessionId: string, name?: string): DeepChatTapeEntryRow[]
}

export interface TapeAnchorReader {
  getLatestReconstructionAnchor(sessionId: string): DeepChatTapeEntryRow | undefined
  getReconstructionAnchorByCompactionAttemptId(
    sessionId: string,
    compactionAttemptId: string
  ): DeepChatTapeEntryRow | undefined
}

export type TapeContextOccupancyEvidence = {
  manifest: DeepChatTapeViewManifestRecord | null
  providerAttempt: TapeProviderAttemptRecord | null
  latestReconstructionAnchorEntryId: number | null
}

export interface TapeContextOccupancyReader {
  getContextOccupancyEvidence(sessionId: string): TapeContextOccupancyEvidence
}

export interface TapeAnchorWriter {
  appendAnchor(input: TapeAnchorAppendInput): DeepChatTapeEntryRow
}

export interface TapeInspectionReader {
  getEffectiveMessageSourceSpan(
    sessionId: string,
    entryIds: number[]
  ): TapeEffectiveMessageSourceEntry[]
  listMemoryViewManifestsByAgent(
    agentId: string,
    options?: { sessionId?: string; limit?: number; messageId?: string }
  ): TapeMemoryViewManifestInspection[]
}

export interface TapeSessionInspectionReader {
  getTapeInspectorHead(sessionId: string): TapeInspectorHead | null
  listTapeInspectorPage(input: ListTapeInspectorPageInput): ListTapeInspectorPageOutput
  resolveTapeInspectorEvidenceEntries(
    input: ResolveTapeInspectorEvidenceEntriesInput
  ): ResolveTapeInspectorEvidenceEntriesOutput
  getTapeInspectorRecordDetail(
    input: GetTapeInspectorRecordDetailInput
  ): GetTapeInspectorRecordDetailOutput
  exportTapeInspectorSupportFacts(
    input: ExportTapeInspectorSupportFactsInput
  ): ExportTapeInspectorSupportFactsOutput
}

export interface TapeEffectiveMessageSourceEntry {
  entryId: number
  record: Pick<ChatMessageRecord, 'role' | 'content' | 'orderSeq'>
}

export interface TapeMemoryViewManifestInspection {
  sessionId: string
  messageId: string | null
  entryId: number
  policyVersion: number | null
  tokenBudget: number
  estimatedTokens: number
  selectedCount: number
  selectedIds: string[] | null
  droppedCount: number
  queryHash: string | null
  allocation?: TapeMemoryContributionBudgetInspection | null
  createdAt: number
}

export interface TapeMemoryContributionTokenInspection {
  directive: number
  persona: number
  working: number
  queryRecall: number
}

export interface TapeMemoryContributionBudgetInspection {
  policyVersion: number
  totalTokenBudget: number
  overheadTokens: number
  demand: TapeMemoryContributionTokenInspection
  allocated: TapeMemoryContributionTokenInspection
  used: TapeMemoryContributionTokenInspection
  borrowed: TapeMemoryContributionTokenInspection
  unallocatedTokens: number
  estimatedTotalTokens: number
  unusedTokens: number
  constrained: boolean
}

export interface TapeLifecycleAdmin {
  initializeSessionTape(sessionId: string): void
  deleteSessionTape(sessionId: string): void
  resetSessionTape(sessionId: string): void
}

export type SessionTapeCapabilities = TapeToolFactWriter &
  TapeMessageFactWriter &
  TapeProjectionHeadReader &
  TapeProviderAttemptReader &
  TapeProviderAttemptWriter &
  TapeCompactionModelCallReader &
  TapeCompactionModelCallWriter &
  TapeContextOccupancyReader &
  TapeNonContextEntryReader &
  TapeReconciliationPort &
  TapeViewManifestReader &
  TapeEffectiveUserMessageSourceReader &
  TapeExecutionViewManifestReader &
  TapeSkillRequestAuthorityReader &
  TapeRunViewManifestReader &
  TapeViewManifestWriter &
  TapeToolSurfaceViewReader &
  TapeToolSurfaceViewWriter &
  TapeAnchorReader &
  TapeAnchorWriter &
  TapeInspectionReader &
  TapeSessionInspectionReader &
  TapeLifecycleAdmin &
  ExecutionJournalWriter &
  ExecutionJournalAuditReader &
  ExecutionJournalRecoveryReader &
  TapeIncarnationReader &
  TapeSkillViewResultFactWriter &
  TapeRuntimeSkillViewContextReader &
  TapeSkillMaterializationWriter &
  TapeSkillMaterializationReader
