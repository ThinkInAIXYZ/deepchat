import type { SessionReference, SessionReferenceCandidate } from '../../sessionReferences'
import type { OrchestrationPolicy } from '../../orchestration/policy'
import type { ToolMode } from '../../toolMode'
import type { SearchResult } from '@shared/types/core/search'
import type {
  Agent,
  AgentTransferImpact,
  AgentTapeContextResult,
  MessageTraceRecord,
  PendingSessionInputRecord
} from '@shared/types/agent-interface'
import type { DeepChatTapeViewManifestRecord } from '@shared/types/tape-view-manifest'
import type {
  ExportTapeInspectorSupportTraceInput,
  ExportTapeInspectorSupportTraceOutput,
  GetTapeInspectorRecordDetailInput,
  GetTapeInspectorRecordDetailOutput,
  ListTapeInspectorEvidenceInput,
  ListTapeInspectorEvidenceOutput,
  ListTapeInspectorPageInput,
  ListTapeInspectorPageOutput,
  ResolveTapeInspectorEvidenceEntriesInput,
  ResolveTapeInspectorEvidenceEntriesOutput,
  TapeInspectorEvidenceRecord,
  TapeInspectorFactRecord,
  TapeInspectorRecordDetail
} from '@shared/types/tape-inspector'
import {
  TAPE_INSPECTOR_SUPPORT_EVIDENCE_LIMIT,
  TAPE_INSPECTOR_SUPPORT_FACT_LIMIT
} from '@shared/types/tape-inspector'
import {
  DEEPCHAT_NESTED_EXECUTION_AUDIT_OPERATION_LIMIT,
  type DeepChatNestedExecutionAudit
} from '@shared/types/execution-journal-audit'
import {
  type AttachmentFallbackPolicy,
  type AttachmentPreparationSummary,
  type SessionListItem,
  type SessionListItemInput,
  type SessionPageCursor,
  type MessagePageCursor,
  type ChatMessageRecord,
  type ChatMessagePageResult,
  type EntityId,
  type JsonValue,
  type MessageFile,
  type UserMessageInlineItem,
  type PermissionMode,
  type SendMessageInput,
  type SessionCompactionSnapshot,
  type SessionCompactionSnapshotInput,
  type SessionCompactionState,
  type SessionCompactionStateInput,
  type SessionContextOccupancySnapshot,
  type SessionGenerationSettings,
  type SessionGenerationSettingsPatch,
  type SubmissionId,
  type SessionWithState,
  type SessionWithStateInput,
  defineRouteContract,
  type
} from '../common'
import type { RouteContract } from '../common'
import type { AcpConfigState, UsageDashboardData, UsageDashboardDataInput } from '../domainSchemas'
import { PROGRAMMATIC_TOOL_BATCH_MAX_STEPS } from './tools.routes'
import type { AcpAuthChallenge } from './acp-auth.routes'

type TapeInspectorEntryKind =
  | 'event'
  | 'anchor'
  | 'message'
  | 'tool_call'
  | 'tool_result'
  | 'context'

type TapeInspectorFactFamily =
  | 'context'
  | 'journal'
  | 'contract'
  | 'view'
  | 'attempt'
  | 'anchor'
  | 'message'
  | 'lineage'
  | 'tool'
  | 'other'

type TapeInspectorSourceType =
  | 'session'
  | 'message'
  | 'assistant_block'
  | 'tool_call'
  | 'tool_result'
  | 'runtime_event'
  | 'migration'
  | 'summary'
  | 'fork'
  | 'subagent'

type TapeInspectorEntryCursor =
  | { sort: 'entryId'; entryId: number }
  | {
      sort: 'name'
      direction: 'asc' | 'desc'
      nameHash: string
      entryId: number
      snapshotMaxEntryId: number
    }
  | {
      sort: 'kind'
      direction: 'asc' | 'desc'
      kind: TapeInspectorEntryKind
      entryId: number
      snapshotMaxEntryId: number
    }
  | {
      sort: 'createdAt'
      direction: 'asc' | 'desc'
      createdAt: number
      entryId: number
      snapshotMaxEntryId: number
    }

type TapeInspectorSort =
  | { column: 'entryId'; direction: 'asc' }
  | { column: 'name' | 'kind' | 'createdAt'; direction: 'asc' | 'desc' }

type TapeInspectorFacts = {
  toolName?: string
  toolSource?: 'agent' | 'mcp'
  targetServer?: string
  contentPreview?: string
  providerId?: string
  modelId?: string
  status?: string
  outcome?: string
  stopReason?: string
  retryDecision?: string
  errorCode?: string
  isError?: boolean
  selectedCount?: number
  droppedCount?: number
  tokenBudget?: number
  estimatedTokens?: number
  usage?: {
    inputTokens: number
    outputTokens: number
    totalTokens: number
    cacheReadTokens?: number
    cacheWriteTokens?: number
  }
}

type TapeInspectorFactRecordContract = {
  dim?: {
    sessionId: string
    branchId: string
    eventId: string
    sequence: string
    requestId?: string
    semanticName?: string
    ordinal: number
  }
  recordType: 'fact'
  key: `entry:${number}`
  entryId: number
  kind: TapeInspectorEntryKind
  family: TapeInspectorFactFamily
  name: string | null
  sourceType?: TapeInspectorSourceType
  sourceId?: string
  sourceSeq?: number
  createdAt: number
  runId?: string
  messageId?: string
  requestSeq?: number
  logicalRound?: number
  physicalAttempt?: number
  providerToolCallId?: string
  childOrdinal?: number
  facts?: TapeInspectorFacts
  hashes?: {
    payloadHash?: string
    metaHash?: string
    manifestHash?: string
  }
  integrity?: 'valid' | 'invalid' | 'unverified'
  traceEvidenceCount?: number
}

type TapeInspectorEvidenceCursor = { createdAt: number; traceId: string }

type TapeInspectorEvidenceAppendCursor = { rowId: number }

type TapeInspectorEvidenceRecordContract = {
  recordType: 'evidence'
  key: `trace:${string}`
  traceId: string
  messageId: string
  requestSeq: number
  logicalRound?: number
  physicalAttempt?: number
  providerId: string
  modelId: string
  createdAt: number
  truncated: boolean
}

type TapeInspectorRecordDetailContract = {
  record: TapeInspectorFactRecordContract
  disclosure: 'structured' | 'metadata_only'
  provenance: {
    sourceType?: TapeInspectorSourceType
    sourceId?: string
    sourceSeq?: number
    provenanceKey?: string
  }
  hashes: { payloadHash: string; metaHash: string }
  sizes: { payloadBytes: number; metaBytes: number }
  data?: JsonValue
}

type DeepChatNestedExecutionAuditContract = {
  schemaVersion: 1
  state: 'available' | 'corrupt' | 'unavailable'
  operations: Array<{
    runId: string
    requestSeq: number
    providerToolCallId: string
    childOrdinal: number
    toolName: string
    toolSource: 'agent' | 'mcp'
    target: {
      serverName: string
      originalName?: string
      ownerPluginId?: string
    }
    argumentsHash: string
    definitionHash: string
    capabilityHash: string
    status: 'success' | 'error' | 'indeterminate'
    dispatchEntryId: number
    dispatchCreatedAt: number
    outcomeEntryId: number | null
    outcomeCreatedAt: number | null
    responseHash: string | null
    isError: boolean | null
  }>
  truncated: boolean
}

export interface HistorySearchOptions {
  limit?: number
}

export interface HistorySearchSessionHit {
  kind: 'session'
  sessionId: string
  title: string
  projectDir: string | null
  updatedAt: number
}

export interface HistorySearchMessageHit {
  kind: 'message'
  sessionId: string
  messageId: string
  title: string
  role: 'user' | 'assistant'
  snippet: string
  updatedAt: number
}

export type HistorySearchHit = HistorySearchSessionHit | HistorySearchMessageHit

type AcpSessionCommand = {
  name: string
  description: string
  input?: { hint: string } | null
}

export type SessionListFilters = {
  agentId?: EntityId
  projectDir?: string
  includeSubagents?: boolean
  parentSessionId?: EntityId
}

export type CreateSessionInput = {
  agentId: EntityId
  draftSessionId?: EntityId
  message: string
  submissionId?: SubmissionId
  files?: MessageFile[]
  search?: boolean
  inlineItems?: UserMessageInlineItem[]
  projectDir?: string | null
  providerId?: string
  modelId?: string
  permissionMode?: PermissionMode
  activeSkills?: string[]
  disabledAgentTools?: string[]
  orchestrationPolicy?: OrchestrationPolicy
  toolModeOverride?: ToolMode | null
  generationSettings?: SessionGenerationSettingsPatch
}

type SessionIdPayload = { sessionId: EntityId }

export const sessionsCreateDraftRoute = defineRouteContract({
  name: 'sessions.createDraft',
  input: type<{ agentId: EntityId; projectDir: string | null }>(),
  output: type<SessionIdPayload>()
})

export const sessionsDiscardDraftRoute = defineRouteContract({
  name: 'sessions.discardDraft',
  input: type<SessionIdPayload>(),
  output: type<{ discarded: boolean }>()
})

export const sessionsCreateRoute = defineRouteContract({
  name: 'sessions.create',
  input: type<CreateSessionInput>(),
  output: type<{
    session: SessionWithState
    initialTurn?: {
      requestId: EntityId | null
      messageId: EntityId | null
      attachmentPreparation?: AttachmentPreparationSummary
    }
    initialTurnUnconfirmed?: true
  }>()
})

export const sessionsRestoreRoute = defineRouteContract({
  name: 'sessions.restore',
  input: type<{ sessionId: EntityId; limit?: number }>(),
  output: type<{
    session: SessionWithState | null
    messages: ChatMessageRecord[]
    nextCursor: MessagePageCursor | null
    hasMore: boolean
  }>()
})

export const sessionsListMessagesPageRoute = defineRouteContract({
  name: 'sessions.listMessagesPage',
  input: type<{
    sessionId: EntityId
    cursor?: MessagePageCursor | null
    limit?: number
  }>(),
  output: type<ChatMessagePageResult>()
})

export const sessionsListRoute = defineRouteContract({
  name: 'sessions.list',
  acceptsEmptyInput: true,
  input: type<SessionListFilters>(),
  output: type<{ sessions: SessionWithState[] }>()
})

export const sessionsListLightweightRoute = defineRouteContract({
  name: 'sessions.listLightweight',
  acceptsEmptyInput: true,
  input: type<{
    limit?: number
    cursor?: SessionPageCursor | null
    includeSubagents?: boolean
    includeDrafts?: boolean
    projectDir?: string
    projectDirs?: Array<string | null>
    isPinned?: boolean
    agentId?: EntityId
    prioritizeSessionId?: EntityId
    query?: string
  }>(),
  output: type<{
    items: SessionListItem[]
    nextCursor: SessionPageCursor | null
    hasMore: boolean
  }>()
})

export const sessionsGetLightweightByIdsRoute = defineRouteContract({
  name: 'sessions.getLightweightByIds',
  input: type<{ sessionIds: EntityId[] }>(),
  output: type<{ items: SessionListItem[] }>()
})

export const sessionsActivateRoute = defineRouteContract({
  name: 'sessions.activate',
  input: type<SessionIdPayload>(),
  output: type<{ activated: true }>()
})

export const sessionsDeactivateRoute = defineRouteContract({
  name: 'sessions.deactivate',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ deactivated: true }>()
})

export const sessionsGetActiveRoute = defineRouteContract({
  name: 'sessions.getActive',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ session: SessionWithState | null }>()
})

export const sessionsEnsureAcpDraftRoute = defineRouteContract({
  name: 'sessions.ensureAcpDraft',
  input: type<{
    agentId: EntityId
    projectDir: string
    permissionMode?: PermissionMode
  }>(),
  output: type<
    | { status: 'ready'; session: SessionWithState }
    | {
        status: 'auth_required'
        session: SessionWithState
        challenge: AcpAuthChallenge
      }
  >()
})

export const sessionsListPendingInputsRoute = defineRouteContract({
  name: 'sessions.listPendingInputs',
  input: type<SessionIdPayload>(),
  output: type<{ items: PendingSessionInputRecord[]; resumeAvailable: boolean }>()
})

export const sessionsResumePendingQueueRoute = defineRouteContract({
  name: 'sessions.resumePendingQueue',
  input: type<SessionIdPayload>(),
  output: type<{ started: boolean }>()
})

type PendingInputIdPayload = { sessionId: EntityId; itemId: EntityId }

export const sessionsRetryPendingQueueInputRoute = defineRouteContract({
  name: 'sessions.retryPendingQueueInput',
  input: type<PendingInputIdPayload>(),
  output: type<{ accepted: boolean; started: boolean }>()
})

type PendingInputPayload = string | SendMessageInput

type PendingInputResult = { item: PendingSessionInputRecord }

export const sessionsQueuePendingInputRoute = defineRouteContract({
  name: 'sessions.queuePendingInput',
  input: type<{ sessionId: EntityId; content: PendingInputPayload }>(),
  output: type<PendingInputResult>()
})

export const sessionsUpdateQueuedInputRoute = defineRouteContract({
  name: 'sessions.updateQueuedInput',
  input: type<{
    sessionId: EntityId
    itemId: EntityId
    content: PendingInputPayload
  }>(),
  output: type<PendingInputResult>()
})

export const sessionsMoveQueuedInputRoute = defineRouteContract({
  name: 'sessions.moveQueuedInput',
  input: type<{
    sessionId: EntityId
    itemId: EntityId
    toIndex: number
  }>(),
  output: type<{ items: PendingSessionInputRecord[] }>()
})

export const sessionsConvertPendingInputToSteerRoute = defineRouteContract({
  name: 'sessions.convertPendingInputToSteer',
  input: type<PendingInputIdPayload>(),
  output: type<PendingInputResult>()
})

export const sessionsSteerPendingInputRoute = defineRouteContract({
  name: 'sessions.steerPendingInput',
  input: type<PendingInputIdPayload>(),
  output: type<PendingInputResult>()
})

export const sessionsDeletePendingInputRoute = defineRouteContract({
  name: 'sessions.deletePendingInput',
  input: type<PendingInputIdPayload>(),
  output: type<{ deleted: true }>()
})

export const sessionsResolveBlockedPendingInputRoute = defineRouteContract({
  name: 'sessions.resolveBlockedPendingInput',
  input: type<{
    sessionId: EntityId
    itemId: EntityId
    action: 'retry' | 'send_without_image_content'
  }>(),
  output: type<PendingInputResult>()
})

export const sessionsRetryMessageRoute = defineRouteContract({
  name: 'sessions.retryMessage',
  input: type<{
    sessionId: EntityId
    messageId: EntityId
    attachmentFallbackPolicy?: AttachmentFallbackPolicy
  }>(),
  output: type<{
    retried: boolean
    accepted: boolean
    attachmentPreparation?: AttachmentPreparationSummary
  }>()
})

export const sessionsDeleteMessageRoute = defineRouteContract({
  name: 'sessions.deleteMessage',
  input: type<{ sessionId: EntityId; messageId: EntityId }>(),
  output: type<{ deleted: true }>()
})

export const sessionsEditUserMessageRoute = defineRouteContract({
  name: 'sessions.editUserMessage',
  input: type<{
    sessionId: EntityId
    messageId: EntityId
    text: string
    inlineItems?: UserMessageInlineItem[]
  }>(),
  output: type<{ message: ChatMessageRecord }>()
})

type SessionResult = { session: SessionWithState }

type SessionResultInput = { session: SessionWithStateInput }

export const sessionsForkRoute = defineRouteContract({
  name: 'sessions.fork',
  input: type<{
    sourceSessionId: EntityId
    targetMessageId: EntityId
    newTitle?: string
  }>(),
  output: type<SessionResult>()
})

export const sessionsSearchReferenceCandidatesRoute = defineRouteContract({
  name: 'sessions.searchReferenceCandidates',
  input: type<{
    projectDir: string | null
    query: string
    excludeSessionId?: EntityId
  }>(),
  output: type<{ items: SessionReferenceCandidate[] }>()
})

export const sessionsResolveReferenceRoute = defineRouteContract({
  name: 'sessions.resolveReference',
  input: type<{ sessionId: EntityId; expectedTapeIncarnationId?: string }>(),
  output: type<{ reference: SessionReference }>()
})

export const sessionsSearchHistoryRoute = defineRouteContract({
  name: 'sessions.searchHistory',
  input: type<{ query: string; options?: { limit?: number } }>(),
  output: type<{ hits: HistorySearchHit[] }>()
})

export const sessionsGetSearchResultsRoute = defineRouteContract({
  name: 'sessions.getSearchResults',
  input: type<{ messageId: EntityId; searchId?: string }>(),
  output: type<{ results: SearchResult[] }>()
})

export const sessionsGetTapeContextRoute = defineRouteContract({
  name: 'sessions.getTapeContext',
  input: type<{
    sessionId: EntityId
    entryIds: number[]
    options?: {
      before?: number
      after?: number
      limit?: number
      maxBytesPerEntry?: number
      maxTotalBytes?: number
      sourceSessionId?: EntityId
    }
  }>(),
  output: type<{ context: AgentTapeContextResult }>()
})

type ListTapeInspectorPageInputContract =
  | {
      sessionId: EntityId
      expectedTapeIncarnationId?: string
      limit?: number
      sort?: TapeInspectorSort
      filters?: {
        kinds?: TapeInspectorEntryKind[]
        families?: TapeInspectorFactFamily[]
        name?: string
        namePrefix?: string
        factStatus?: string
        errorsOnly?: boolean
        messageId?: string
        requestSeq?: number
      }
      mode: 'tail'
      cursor?: undefined
    }
  | {
      sessionId: EntityId
      limit?: number
      sort?: TapeInspectorSort
      filters?: {
        kinds?: TapeInspectorEntryKind[]
        families?: TapeInspectorFactFamily[]
        name?: string
        namePrefix?: string
        factStatus?: string
        errorsOnly?: boolean
        messageId?: string
        requestSeq?: number
      }
      expectedTapeIncarnationId: string
      mode: 'older' | 'newer'
      cursor: TapeInspectorEntryCursor
    }

type ListTapeInspectorPageOutputContract =
  | {
      status: 'ok'
      tapeIncarnationId: string
      snapshotMaxEntryId: number
      records: TapeInspectorFactRecordContract[]
      nextCursor: TapeInspectorEntryCursor | null
    }
  | {
      status: 'reset'
      tapeIncarnationId: string
      snapshotMaxEntryId: number
    }

export const sessionsListTapeInspectorPageRoute = defineRouteContract({
  name: 'sessions.listTapeInspectorPage',
  input: type<ListTapeInspectorPageInputContract>(),
  output: type<ListTapeInspectorPageOutputContract>()
})

type ListTapeInspectorEvidenceInputContract =
  | {
      sessionId: EntityId
      limit?: number
      messageId?: string
      requestSeq?: number
      physicalAttempt?: number | null
      mode: 'older'
      cursor?: TapeInspectorEvidenceCursor
    }
  | {
      sessionId: EntityId
      limit?: number
      messageId?: string
      requestSeq?: number
      physicalAttempt?: number | null
      mode: 'newer'
      cursor?: TapeInspectorEvidenceAppendCursor
    }

type ListTapeInspectorEvidenceOutputContract = {
  records: TapeInspectorEvidenceRecordContract[]
  nextCursor: TapeInspectorEvidenceCursor | null
  newerCursor: TapeInspectorEvidenceAppendCursor | null
}

export const sessionsListTapeInspectorEvidenceRoute = defineRouteContract({
  name: 'sessions.listTapeInspectorEvidence',
  input: type<ListTapeInspectorEvidenceInputContract>(),
  output: type<ListTapeInspectorEvidenceOutputContract>()
})

type TapeInspectorEvidenceEntryIdentity = {
  messageId: string
  requestSeq: number
  physicalAttempt: number
}

type ResolveTapeInspectorEvidenceEntriesInputContract = {
  sessionId: EntityId
  expectedTapeIncarnationId: string
  identities: TapeInspectorEvidenceEntryIdentity[]
}

type ResolveTapeInspectorEvidenceEntriesOutputContract =
  | {
      status: 'ok'
      tapeIncarnationId: string
      resolutions: Array<TapeInspectorEvidenceEntryIdentity & { entryId: number | null }>
    }
  | { status: 'reset'; tapeIncarnationId: string }

export const sessionsResolveTapeInspectorEvidenceEntriesRoute = defineRouteContract({
  name: 'sessions.resolveTapeInspectorEvidenceEntries',
  input: type<ResolveTapeInspectorEvidenceEntriesInputContract>(),
  output: type<ResolveTapeInspectorEvidenceEntriesOutputContract>()
})

type GetTapeInspectorRecordDetailOutputContract =
  | {
      status: 'ok'
      tapeIncarnationId: string
      detail: TapeInspectorRecordDetailContract
    }
  | { status: 'not_found'; tapeIncarnationId: string }
  | { status: 'reset'; tapeIncarnationId: string }

type GetTapeInspectorRecordDetailInputContract = {
  sessionId: EntityId
  expectedTapeIncarnationId: string
  entryId: number
}

export const sessionsGetTapeInspectorRecordDetailRoute = defineRouteContract({
  name: 'sessions.getTapeInspectorRecordDetail',
  input: type<GetTapeInspectorRecordDetailInputContract>(),
  output: type<GetTapeInspectorRecordDetailOutputContract>()
})

type ExportTapeInspectorSupportTraceOutputContract =
  | {
      status: 'ok'
      trace: {
        schemaVersion: 1
        exportedAt: number
        sessionId: EntityId
        tapeIncarnationId: string
        snapshotMaxEntryId: number
        facts: TapeInspectorRecordDetailContract[]
        evidence: TapeInspectorEvidenceRecordContract[]
        truncated: {
          facts: boolean
          evidence: boolean
          detailData: boolean
        }
      }
    }
  | {
      status: 'reset'
      tapeIncarnationId: string
      snapshotMaxEntryId: number
    }

type ExportTapeInspectorSupportTraceInputContract = {
  sessionId: EntityId
  expectedTapeIncarnationId: string
}

export const sessionsExportTapeInspectorSupportTraceRoute = defineRouteContract({
  name: 'sessions.exportTapeInspectorSupportTrace',
  input: type<ExportTapeInspectorSupportTraceInputContract>(),
  output: type<ExportTapeInspectorSupportTraceOutputContract>()
})

export const sessionsSubscribeTapeInspectorHeadRoute = defineRouteContract({
  name: 'sessions.subscribeTapeInspectorHead',
  input: type<{ sessionId: EntityId; subscriptionId: string }>(),
  output: type<{
    subscribed: true
    tapeIncarnationId: string
    maxEntryId: number
  }>()
})

export const sessionsUnsubscribeTapeInspectorHeadRoute = defineRouteContract({
  name: 'sessions.unsubscribeTapeInspectorHead',
  input: type<{ subscriptionId: string }>(),
  output: type<{ unsubscribed: true }>()
})

export const sessionsListMessageTracesRoute = defineRouteContract({
  name: 'sessions.listMessageTraces',
  input: type<{ messageId: EntityId }>(),
  output: type<{
    traces: MessageTraceRecord[]
    manifests: DeepChatTapeViewManifestRecord[]
    nestedExecutions: DeepChatNestedExecutionAuditContract
  }>()
})

export const sessionsTranslateTextRoute = defineRouteContract({
  name: 'sessions.translateText',
  input: type<{
    text: string
    locale?: string
    agentId?: EntityId
  }>(),
  output: type<{ text: string }>()
})

export const sessionsGetAgentsRoute = defineRouteContract({
  name: 'sessions.getAgents',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ agents: Agent[] }>()
})

export const sessionsGetUsageDashboardRoute = defineRouteContract({
  name: 'sessions.getUsageDashboard',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ dashboard: UsageDashboardData }>()
})

export const sessionsRenameRoute = defineRouteContract({
  name: 'sessions.rename',
  input: type<{ sessionId: EntityId; title: string }>(),
  output: type<SessionResult>()
})

export const sessionsTogglePinnedRoute = defineRouteContract({
  name: 'sessions.togglePinned',
  input: type<{ sessionId: EntityId; pinned: boolean }>(),
  output: type<SessionResult>()
})

export const sessionsClearMessagesRoute = defineRouteContract({
  name: 'sessions.clearMessages',
  input: type<SessionIdPayload>(),
  output: type<{ cleared: true }>()
})

export const sessionsCompactRoute = defineRouteContract({
  name: 'sessions.compact',
  input: type<SessionIdPayload>(),
  output: type<{ compacted: boolean; state: SessionCompactionState }>()
})

export const sessionsGetCompactionSnapshotRoute = defineRouteContract({
  name: 'sessions.getCompactionSnapshot',
  input: type<SessionIdPayload>(),
  output: type<SessionCompactionSnapshot>()
})

export const sessionsGetContextOccupancyRoute = defineRouteContract({
  name: 'sessions.getContextOccupancy',
  input: type<SessionIdPayload>(),
  output: type<SessionContextOccupancySnapshot>()
})

export const sessionsExportRoute = defineRouteContract({
  name: 'sessions.export',
  input: type<{ sessionId: EntityId; format: 'markdown' | 'html' | 'txt' | 'nowledge-mem' }>(),
  output: type<{ filename: string; content: string }>()
})

export const sessionsExportToObsidianRoute = defineRouteContract({
  name: 'sessions.exportToObsidian',
  input: type<{ sessionId: EntityId; chooseVault?: boolean }>(),
  output: type<
    | { status: 'canceled' }
    | {
        status: 'exported'
        filename: string
        filePath: string
        vaultPath: string
      }
  >()
})

export const sessionsDeleteRoute = defineRouteContract({
  name: 'sessions.delete',
  input: type<SessionIdPayload>(),
  output: type<{ deleted: true }>()
})

export const sessionsGetAgentTransferImpactRoute = defineRouteContract({
  name: 'sessions.getAgentTransferImpact',
  input: type<{ agentId: EntityId }>(),
  output: type<{ impact: AgentTransferImpact }>()
})

export const sessionsMoveAgentSessionsRoute = defineRouteContract({
  name: 'sessions.moveAgentSessions',
  input: type<{ fromAgentId: EntityId; toAgentId: EntityId }>(),
  output: type<{ movedSessionIds: EntityId[]; deletedSessionIds: EntityId[] }>()
})

export const sessionsDeleteAgentSessionsRoute = defineRouteContract({
  name: 'sessions.deleteAgentSessions',
  input: type<{ agentId: EntityId }>(),
  output: type<{ deletedSessionIds: EntityId[] }>()
})

export const sessionsMoveToAgentRoute = defineRouteContract({
  name: 'sessions.moveToAgent',
  input: type<{ sessionId: EntityId; toAgentId: EntityId }>(),
  output: type<SessionResult>()
})

export const sessionsGetAcpSessionCommandsRoute = defineRouteContract({
  name: 'sessions.getAcpSessionCommands',
  input: type<SessionIdPayload>(),
  output: type<{ commands: AcpSessionCommand[] }>()
})

export const sessionsGetAcpSessionConfigOptionsRoute = defineRouteContract({
  name: 'sessions.getAcpSessionConfigOptions',
  input: type<SessionIdPayload>(),
  output: type<{ state: AcpConfigState | null }>()
})

export const sessionsSetAcpSessionConfigOptionRoute = defineRouteContract({
  name: 'sessions.setAcpSessionConfigOption',
  input: type<{
    sessionId: EntityId
    configId: string
    value: string | boolean
  }>(),
  output: type<{ state: AcpConfigState | null }>()
})

export const sessionsGetPermissionModeRoute = defineRouteContract({
  name: 'sessions.getPermissionMode',
  input: type<SessionIdPayload>(),
  output: type<{ mode: PermissionMode }>()
})

export const sessionsSetPermissionModeRoute = defineRouteContract({
  name: 'sessions.setPermissionMode',
  input: type<{ sessionId: EntityId; mode: PermissionMode }>(),
  output: type<{ updated: true }>()
})

export const sessionsSetModelRoute = defineRouteContract({
  name: 'sessions.setModel',
  input: type<{
    sessionId: EntityId
    providerId: string
    modelId: string
  }>(),
  output: type<SessionResult>()
})

export const sessionsSetProjectDirRoute = defineRouteContract({
  name: 'sessions.setProjectDir',
  input: type<{ sessionId: EntityId; projectDir: string | null }>(),
  output: type<{ session: SessionWithState & { activeSkills?: string[] } }>()
})

export const sessionsGetGenerationSettingsRoute = defineRouteContract({
  name: 'sessions.getGenerationSettings',
  input: type<SessionIdPayload>(),
  output: type<{
    settings: (SessionGenerationSettings & { persistedMaxTokens?: number | null }) | null
  }>()
})

export const sessionsGetDisabledAgentToolsRoute = defineRouteContract({
  name: 'sessions.getDisabledAgentTools',
  input: type<SessionIdPayload>(),
  output: type<{ disabledAgentTools: string[] }>()
})

export const sessionsSetToolModeRoute = defineRouteContract({
  name: 'sessions.setToolMode',
  input: type<{ sessionId: EntityId; override: ToolMode | null }>(),
  output: type<SessionResult>()
})

export const sessionsUpdateDisabledAgentToolsRoute = defineRouteContract({
  name: 'sessions.updateDisabledAgentTools',
  input: type<{ sessionId: EntityId; disabledAgentTools: string[] }>(),
  output: type<{ disabledAgentTools: string[] }>()
})

export const sessionsUpdateGenerationSettingsRoute = defineRouteContract({
  name: 'sessions.updateGenerationSettings',
  input: type<{ sessionId: EntityId; settings: SessionGenerationSettingsPatch }>(),
  output: type<{
    settings: SessionGenerationSettings & { persistedMaxTokens?: number | null }
  }>()
})
