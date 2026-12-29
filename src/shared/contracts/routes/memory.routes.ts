import {
  defineRouteContract,
  type DimTimelinePosition,
  type,
  type RouteContractInput,
  type RouteContractOutput
} from '../common'
import {
  AGENT_MEMORY_AUDIT_ACTOR_TYPES,
  AGENT_MEMORY_AUDIT_FAILURE_STATUSES,
  AGENT_MEMORY_AUDIT_STATUSES,
  AGENT_MEMORY_CATEGORIES,
  AGENT_MEMORY_DIRECTIVE_SOURCES,
  AGENT_MEMORY_DIRECTIVE_STATUSES,
  AGENT_MEMORY_SCOPE_TYPES,
  AGENT_MEMORY_HEALTH_CATEGORY_KEYS,
  AGENT_MEMORY_HEALTH_KIND_KEYS,
  AGENT_MEMORY_HEALTH_STATUS_KEYS,
  AGENT_MEMORY_HEALTH_TOP_KIND_KEYS,
  AGENT_MEMORY_TEMPORAL_KINDS,
  AGENT_MEMORY_TEMPORAL_PRECISIONS,
  MEMORY_MAINTENANCE_BUDGET_STEPS,
  MEMORY_RECALL_LATENCY_STAGES,
  MEMORY_RETRIEVAL_DEGRADATION_CAUSES,
  MEMORY_RETRIEVAL_OUTCOMES,
  MEMORY_RETRIEVAL_PURPOSES
} from '../../types/agent-memory'

export type DimMemorySource = {
  kind: 'dim'
  sessionId: string
  branchId: string
  through: string
  messageId: string
}

type MemorySource = number | DimMemorySource

export type MemoryScopeInput =
  | { type: 'agent' }
  | { type: 'user'; id: string }
  | { type: 'project'; id: string }
  | { type: 'session'; id: string }

export type MemoryScopeContextInput = {
  userId?: string
  projectId?: string
  sessionId?: string
}

type MemoryItemBase = {
  id: string
  agentId: string
  scopeType: (typeof AGENT_MEMORY_SCOPE_TYPES)[number]
  scopeId: string | null
  kind: (typeof AGENT_MEMORY_HEALTH_TOP_KIND_KEYS)[number]
  category: (typeof AGENT_MEMORY_CATEGORIES)[number] | null
  content: string
  importance: number
  status: (typeof AGENT_MEMORY_HEALTH_STATUS_KEYS)[number]
  sourceSession: string | null
  sourceEntryIds: MemorySource[] | null
  supersededBy: string | null
  createdAt: number
  confidence?: number | null
  temporalKind: (typeof AGENT_MEMORY_TEMPORAL_KINDS)[number]
  validFrom: number | null
  validUntil: number | null
  temporalConfidence: number | null
  temporalPrecision: (typeof AGENT_MEMORY_TEMPORAL_PRECISIONS)[number] | null
  temporalTimeZone: string | null
  conflictState?: string | null
  conflictWith?: string | null
  personaState?: 'draft' | 'active' | 'superseded' | 'rejected' | null
  isAnchor?: boolean
  needsReview?: boolean
}

export type MemoryItem = MemoryItemBase

export type MemorySearchResult = MemoryItemBase & {
  score: number
  sources?: { vec?: boolean; fts?: boolean }
  similarity?: number
}

export type MemoryAddResult = {
  action: 'created' | 'updated' | 'superseded' | 'challenged' | 'noop'
  memoryId?: string
  supersededId?: string
  conflictWith?: string
  reauthorized?: boolean
  reason?: string
}

export type MemoryUpdateResult = {
  action: 'updated' | 'superseded' | 'folded' | 'noop'
  memoryId?: string
  supersededId?: string
  reason?:
    | 'not-editable'
    | 'conflict'
    | 'suppressed'
    | 'duplicate'
    | 'forgotten'
    | 'empty'
    | 'content-too-large'
}

export type MemoryStatusDto = {
  total: number
  pendingEmbedding: number
  hasPersona: boolean
  activeMemoryCount: number
  archivedMemoryCount: number
  conflictCount: number
  personaDraftCount: number
  personaVersionCount: number
  directiveDraftCount: number
  activeDirectiveCount: number
  reindexing?: boolean
  lastReindex?: {
    outcome: 'completed' | 'blocked' | 'aborted'
    finishedAt: number
    lastError: {
      message: string
      retryable: boolean
      code?:
        | 'agent-unavailable'
        | 'embedding-model-changed'
        | 'embedding-invalid'
        | 'vector-store-unavailable'
        | 'pending-restart'
        | 'drain-stalled'
    } | null
  }
}

export type MemoryStatusDtoInput = {
  total: number
  pendingEmbedding: number
  hasPersona: boolean
  activeMemoryCount: number
  archivedMemoryCount: number
  conflictCount: number
  personaDraftCount: number
  personaVersionCount: number
  directiveDraftCount?: number
  activeDirectiveCount?: number
  reindexing?: boolean
  lastReindex?: {
    outcome: 'completed' | 'blocked' | 'aborted'
    finishedAt: number
    lastError: {
      message: string
      retryable: boolean
      code?:
        | 'agent-unavailable'
        | 'embedding-model-changed'
        | 'embedding-invalid'
        | 'vector-store-unavailable'
        | 'pending-restart'
        | 'drain-stalled'
    } | null
  }
}

type MemoryDirectiveItemBase = {
  id: string
  agentId: string
  status: (typeof AGENT_MEMORY_DIRECTIVE_STATUSES)[number]
  source: (typeof AGENT_MEMORY_DIRECTIVE_SOURCES)[number]
  content: string
  createdAt: number
  updatedAt: number
}

export type MemoryDirectiveItem =
  | (MemoryDirectiveItemBase & { kind: 'instruction'; topic: null })
  | (MemoryDirectiveItemBase & { kind: 'suppress_topic'; topic: string })

export type MemoryDirectiveCreateInput =
  | { kind: 'instruction'; content: string }
  | {
      kind: 'suppress_topic'
      content: string
      topic: string
    }

export type MemoryCommandRejectionReason =
  | 'unavailable'
  | 'not-found'
  | 'invalid-state'
  | 'conflict'
  | 'stale'
  | 'anchored'

export type MemoryCommandResult =
  | { action: 'applied' }
  | { action: 'rejected'; reason: MemoryCommandRejectionReason }

export type MemoryDirectiveCommandRejectionReason = 'capacity' | 'not-found' | 'unavailable'

export type MemoryDirectiveCommandResult =
  | { action: 'applied'; directive: MemoryDirectiveItem }
  | {
      action: 'rejected'
      directive: null
      reason: MemoryDirectiveCommandRejectionReason
    }

export const MEMORY_HEALTH_DEFAULT_AUDIT_SCAN_LIMIT = 200

export const MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_PREVIEW_LIMIT = 25

export const MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_SCAN_LIMIT = 200

function createZeroCountRecord<const Keys extends readonly string[]>(
  keys: Keys
): Record<Keys[number], number> {
  return Object.fromEntries(keys.map((key) => [key, 0])) as Record<Keys[number], number>
}

export type MemoryHealthTopItem = {
  id: string
  kind: (typeof AGENT_MEMORY_HEALTH_TOP_KIND_KEYS)[number]
  category: (typeof AGENT_MEMORY_CATEGORIES)[number] | null
  content: string
  importance: number
  accessCount: number
  lastAccessed: number | null
}

export type MemoryHealthRecentFailure = {
  eventType: string
  status: (typeof AGENT_MEMORY_AUDIT_FAILURE_STATUSES)[number]
  reason: string | null
  createdAt: number
}

export type MemoryDistributionDto = {
  samples: number
  p50: number | null
  p95: number | null
  max: number | null
}

type MemoryRetrievalDiagnostics = {
  latencyMs: Record<(typeof MEMORY_RECALL_LATENCY_STAGES)[number], MemoryDistributionDto>
  ftsCandidates: number
  vectorCandidates: number
  selected: number
  outcomeCounts: Record<(typeof MEMORY_RETRIEVAL_OUTCOMES)[number], number>
  degradationCounts: Record<(typeof MEMORY_RETRIEVAL_DEGRADATION_CAUSES)[number], number>
}

export type MemoryRuntimeDiagnosticsDto = {
  agent: {
    retrieval: Record<(typeof MEMORY_RETRIEVAL_PURPOSES)[number], MemoryRetrievalDiagnostics>
    queryEmbeddingCircuit: {
      state: 'closed' | 'open' | 'halfOpen'
      failures: number
      openCount: number
      skipped: number
    }
    extraction: {
      chunksCompleted: number
      chunksCancelled: number
      chunksFailed: number
      llmCalls: number
      casRetries: number
    }
    embedding: {
      batchSize: MemoryDistributionDto
      drainDurationMs: MemoryDistributionDto
      succeeded: number
      failed: number
      ftsOnly: number
    }
    maintenance: {
      cheapDurationMs: MemoryDistributionDto
      heavyDurationMs: MemoryDistributionDto
      completed: number
      skipped: number
      failed: number
      llmCalls: number
      llmTokens: number
      budgetDeniedByStep: Record<(typeof MEMORY_MAINTENANCE_BUDGET_STEPS)[number], number>
    }
  }
  process: {
    extractionQueue: { depth: number; oldestQueuedAgeMs: number | null }
    embeddingBacklog: { pending: number; activeAgents: number }
    vector: {
      openStores: number
      openStoresHighWater: number
      activeLeases: number
      activeLeasesHighWater: number
      evictions: number
      warmupSucceeded: number
      warmupDeferred: number
      warmupFailed: number
    }
    providerAdmission: {
      queued: number
      admissionDecisions: {
        admitted: number
        rateLimited: number
        capacityRejected: number
      }
      raceEvents: {
        deadline: number
        aborted: number
        lateSettled: number
      }
    }
  }
}

export type MemoryHealthDto = {
  totalRows: number
  byKind: Record<(typeof AGENT_MEMORY_HEALTH_KIND_KEYS)[number], number>
  byCategory: Record<(typeof AGENT_MEMORY_HEALTH_CATEGORY_KEYS)[number], number>
  byStatus: Record<(typeof AGENT_MEMORY_HEALTH_STATUS_KEYS)[number], number>
  embeddings: {
    pending: number
    error: number
    ftsOnly: number
    stale: number
  }
  lifecycle: { archiveCandidates: number; archived: number }
  conflicts: { conflicted: number; challenged: number }
  access: { topAccessed: MemoryHealthTopItem[]; neverAccessed: number }
  quality: {
    importanceAvg: number | null
    importanceMedian: number | null
    confidenceAvg: number | null
  }
  maintenance: {
    completed: number
    skipped: number
    failed: number
    scanLimit: number
    recentFailures: MemoryHealthRecentFailure[]
  }
  runtime: MemoryRuntimeDiagnosticsDto
}

type MemoryLifecycleKind = (typeof AGENT_MEMORY_HEALTH_TOP_KIND_KEYS)[number]

type MemoryLifecycleStatus = (typeof AGENT_MEMORY_HEALTH_STATUS_KEYS)[number]

type MemoryLifecycleDecayTier = 'fresh' | 'aging' | 'stale' | 'archive_candidate'

type MemoryLifecycleRecall = {
  weights: {
    similarity: number
    recency: number
    importance: number
  }
  similarity: number
  similaritySource: 'baseline'
  recency: number
  importance: number
  confidenceFactor: number
  importanceFloor: number
  final: number
  flooredByImportance: boolean
  halfLifeMs: number
}

export type MemoryLifecycle = {
  memoryId: string
  kind: MemoryLifecycleKind
  status: MemoryLifecycleStatus
  recallable: boolean
  decayTier: MemoryLifecycleDecayTier
  recall: MemoryLifecycleRecall | null
  forget: {
    anchorAt: number
    ageDays: number
    halfLifeDays: number
    decayScore: number
    materializedDecay: number | null
    materializedStale: boolean
  }
  archiveEligibility: {
    eligible: boolean
    oldEnough: boolean
    decayedEnough: boolean
    neverAccessed: boolean
    active: boolean
    exempt: boolean
    exemptReasons: Array<'anchor' | 'persona' | 'working'>
    gaps: {
      daysUntilOldEnough?: number
      decayAboveThresholdBy?: number
      accessCount?: number
    }
  }
}

export type MemoryArchiveCandidateLifecyclePreview = {
  lifecycles: MemoryLifecycle[]
  previewLimit: typeof MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_PREVIEW_LIMIT
  scanLimit: typeof MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_SCAN_LIMIT
  scanned: number
  previewTruncated: boolean
  scanTruncated: boolean
}

export function createEmptyArchiveCandidateLifecyclePreview(): MemoryArchiveCandidateLifecyclePreview {
  return {
    lifecycles: [],
    previewLimit: MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_PREVIEW_LIMIT,
    scanLimit: MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_SCAN_LIMIT,
    scanned: 0,
    previewTruncated: false,
    scanTruncated: false
  }
}

export function createEmptyMemoryHealth(
  scanLimit = MEMORY_HEALTH_DEFAULT_AUDIT_SCAN_LIMIT
): MemoryHealthDto {
  const normalizedScanLimit = Number.isFinite(scanLimit)
    ? Math.max(1, Math.floor(scanLimit))
    : MEMORY_HEALTH_DEFAULT_AUDIT_SCAN_LIMIT
  return {
    totalRows: 0,
    byKind: createZeroCountRecord(AGENT_MEMORY_HEALTH_KIND_KEYS),
    byCategory: createZeroCountRecord(AGENT_MEMORY_HEALTH_CATEGORY_KEYS),
    byStatus: createZeroCountRecord(AGENT_MEMORY_HEALTH_STATUS_KEYS),
    embeddings: { pending: 0, error: 0, ftsOnly: 0, stale: 0 },
    lifecycle: { archiveCandidates: 0, archived: 0 },
    conflicts: { conflicted: 0, challenged: 0 },
    access: { topAccessed: [], neverAccessed: 0 },
    quality: { importanceAvg: null, importanceMedian: null, confidenceAvg: null },
    maintenance: {
      completed: 0,
      skipped: 0,
      failed: 0,
      scanLimit: normalizedScanLimit,
      recentFailures: []
    },
    runtime: createEmptyMemoryRuntimeDiagnostics()
  }
}

export function createEmptyMemoryRuntimeDiagnostics(): MemoryRuntimeDiagnosticsDto {
  const distribution = (): MemoryDistributionDto => ({
    samples: 0,
    p50: null,
    p95: null,
    max: null
  })
  return {
    agent: {
      retrieval: Object.fromEntries(
        MEMORY_RETRIEVAL_PURPOSES.map((purpose) => [
          purpose,
          {
            latencyMs: Object.fromEntries(
              MEMORY_RECALL_LATENCY_STAGES.map((stage) => [stage, distribution()])
            ),
            ftsCandidates: 0,
            vectorCandidates: 0,
            selected: 0,
            outcomeCounts: createZeroCountRecord(MEMORY_RETRIEVAL_OUTCOMES),
            degradationCounts: createZeroCountRecord(MEMORY_RETRIEVAL_DEGRADATION_CAUSES)
          }
        ])
      ) as MemoryRuntimeDiagnosticsDto['agent']['retrieval'],
      queryEmbeddingCircuit: {
        state: 'closed',
        failures: 0,
        openCount: 0,
        skipped: 0
      },
      extraction: {
        chunksCompleted: 0,
        chunksCancelled: 0,
        chunksFailed: 0,
        llmCalls: 0,
        casRetries: 0
      },
      embedding: {
        batchSize: distribution(),
        drainDurationMs: distribution(),
        succeeded: 0,
        failed: 0,
        ftsOnly: 0
      },
      maintenance: {
        cheapDurationMs: distribution(),
        heavyDurationMs: distribution(),
        completed: 0,
        skipped: 0,
        failed: 0,
        llmCalls: 0,
        llmTokens: 0,
        budgetDeniedByStep: createZeroCountRecord(MEMORY_MAINTENANCE_BUDGET_STEPS)
      }
    },
    process: {
      extractionQueue: { depth: 0, oldestQueuedAgeMs: null },
      embeddingBacklog: { pending: 0, activeAgents: 0 },
      vector: {
        openStores: 0,
        openStoresHighWater: 0,
        activeLeases: 0,
        activeLeasesHighWater: 0,
        evictions: 0,
        warmupSucceeded: 0,
        warmupDeferred: 0,
        warmupFailed: 0
      },
      providerAdmission: {
        queued: 0,
        admissionDecisions: { admitted: 0, rateLimited: 0, capacityRejected: 0 },
        raceEvents: { deadline: 0, aborted: 0, lateSettled: 0 }
      }
    }
  }
}

type JsonRecord = Record<string, unknown>

type MemoryContributionTokenMap = {
  directive: number
  persona: number
  working: number
  queryRecall: number
}

type MemoryContributionBudget = {
  policyVersion: number
  totalTokenBudget: number
  overheadTokens: number
  demand: MemoryContributionTokenMap
  allocated: MemoryContributionTokenMap
  used: MemoryContributionTokenMap
  borrowed: MemoryContributionTokenMap
  unallocatedTokens: number
  estimatedTotalTokens: number
  unusedTokens: number
  constrained: boolean
}

export type MemoryAuditEvent = {
  id: string
  agentId: string
  eventType: string
  actorType: (typeof AGENT_MEMORY_AUDIT_ACTOR_TYPES)[number]
  sessionId: string | null
  inputRefs: JsonRecord
  outputRefs: JsonRecord
  modelProviderId: string | null
  modelId: string | null
  status: (typeof AGENT_MEMORY_AUDIT_STATUSES)[number]
  reason: string | null
  createdAt: number
}

export type MemoryViewManifest = {
  sessionId: string
  messageId: string | null
  entryId: number | null
  timeline?: DimTimelinePosition
  policyVersion: number | null
  tokenBudget: number
  estimatedTokens: number
  selectedCount: number
  selectedIds: string[] | null
  droppedCount: number
  queryHash: string | null
  allocation?: MemoryContributionBudget | null
  createdAt: number
}

export const MEMORY_PAGE_DEFAULT_LIMIT = 100

export const MEMORY_PAGE_MAX_LIMIT = 100

export type MemoryPageCursorV1 = {
  v: 1
  createdAt: number
  id: string
}

function encodeBase64Url(value: string): string {
  const bytes = new TextEncoder().encode(value)
  let binary = ''
  for (const byte of bytes) binary += String.fromCharCode(byte)
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/u, '')
}

function decodeBase64Url(value: string): string {
  if (!/^[A-Za-z0-9_-]+$/u.test(value)) throw new Error('invalid base64url cursor')
  const remainder = value.length % 4
  if (remainder === 1) throw new Error('invalid base64url cursor length')
  const padded = value.replace(/-/g, '+').replace(/_/g, '/') + '='.repeat((4 - remainder) % 4)
  const binary = atob(padded)
  const bytes = Uint8Array.from(binary, (character) => character.charCodeAt(0))
  const decoded = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  if (encodeBase64Url(decoded) !== value) throw new Error('non-canonical base64url cursor')
  return decoded
}

function parseMemoryPageCursorV1(value: unknown): MemoryPageCursorV1 {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new Error('invalid memory page cursor')
  }
  const record = value as Record<string, unknown>
  const keys = Object.keys(record)
  if (
    keys.length !== 3 ||
    record.v !== 1 ||
    typeof record.createdAt !== 'number' ||
    !Number.isInteger(record.createdAt) ||
    record.createdAt < 0 ||
    typeof record.id !== 'string' ||
    record.id.length < 1
  ) {
    throw new Error('invalid memory page cursor')
  }
  return { v: 1, createdAt: record.createdAt, id: record.id }
}

export function encodeMemoryPageCursor(cursor: MemoryPageCursorV1): string {
  return encodeBase64Url(JSON.stringify(parseMemoryPageCursorV1(cursor)))
}

export function decodeMemoryPageCursor(cursor: string): MemoryPageCursorV1 {
  try {
    return parseMemoryPageCursorV1(JSON.parse(decodeBase64Url(cursor)))
  } catch {
    throw new Error('invalid memory page cursor')
  }
}

export const memoryPageRoute = defineRouteContract({
  name: 'memory.page',
  input: type<{
    agentId: string
    cursor?: string
    limit?: number
  }>(),
  output: type<{ items: MemoryItem[]; nextCursor: string | null }>()
})

export const memoryGetStatusRoute = defineRouteContract({
  name: 'memory.getStatus',
  input: type<{ agentId: string }>(),
  output: type<{ status: MemoryStatusDto }>()
})

export const memoryGetHealthRoute = defineRouteContract({
  name: 'memory.getHealth',
  input: type<{ agentId: string }>(),
  output: type<{ health: MemoryHealthDto }>()
})

export const memoryReindexRoute = defineRouteContract({
  name: 'memory.reindex',
  input: type<{ agentId: string }>(),
  output: type<{ started: boolean }>()
})

export const memoryGetLifecycleRoute = defineRouteContract({
  name: 'memory.getLifecycle',
  input: type<{ agentId: string; memoryId: string }>(),
  output: type<{ lifecycle: MemoryLifecycle | null }>()
})

export const memoryGetArchiveCandidateLifecyclePreviewRoute = defineRouteContract({
  name: 'memory.getArchiveCandidateLifecyclePreview',
  input: type<{ agentId: string }>(),
  output: type<{ preview: MemoryArchiveCandidateLifecyclePreview }>()
})

export const memorySearchRoute = defineRouteContract({
  name: 'memory.search',
  input: type<{
    agentId: string
    query: string
    limit?: number
    scopeContext?: MemoryScopeContextInput
  }>(),
  output: type<{ results: MemorySearchResult[] }>()
})

export const memoryAddRoute = defineRouteContract({
  name: 'memory.add',
  input: type<{
    agentId: string
    content: string
    kind?: 'episodic' | 'semantic'
    category?: (typeof AGENT_MEMORY_CATEGORIES)[number]
    importance?: number
    sessionId?: string
    scope?: MemoryScopeInput
  }>(),
  output: type<{ result: MemoryAddResult }>()
})

export const memoryUpdateRoute = defineRouteContract({
  name: 'memory.update',
  input: type<{
    agentId: string
    memoryId: string
    patch: {
      content?: string
      category?: (typeof AGENT_MEMORY_CATEGORIES)[number] | null
      importance?: number
    }
  }>(),
  output: type<{ result: MemoryUpdateResult }>()
})

export const memoryGetByIdsRoute = defineRouteContract({
  name: 'memory.getByIds',
  input: type<{ agentId: string; memoryIds: string[] }>(),
  output: type<{ memories: MemoryItem[] }>()
})

export const memoryListAuditEventsRoute = defineRouteContract({
  name: 'memory.listAuditEvents',
  input: type<{
    agentId: string
    eventType?: string
    actorType?: (typeof AGENT_MEMORY_AUDIT_ACTOR_TYPES)[number]
    sessionId?: string
    status?: (typeof AGENT_MEMORY_AUDIT_STATUSES)[number]
    startCreatedAt?: number
    endCreatedAt?: number
    limit?: number
  }>(),
  output: type<{ events: MemoryAuditEvent[] }>()
})

export const memoryListViewManifestsRoute = defineRouteContract({
  name: 'memory.listViewManifests',
  input: type<{
    agentId: string
    sessionId?: string
    messageId?: string
    limit?: number
  }>(),
  output: type<{ manifests: MemoryViewManifest[] }>()
})

export const memoryDeleteRoute = defineRouteContract({
  name: 'memory.delete',
  input: type<{ agentId: string; memoryId: string }>(),
  output: type<MemoryCommandResult>()
})

export const memoryArchiveRoute = defineRouteContract({
  name: 'memory.archive',
  input: type<{ agentId: string; memoryId: string }>(),
  output: type<MemoryCommandResult>()
})

export const memoryClearRoute = defineRouteContract({
  name: 'memory.clear',
  input: type<{ agentId: string }>(),
  output: type<{ removed: number; cleanupPendingRestart: boolean }>()
})

export const memoryRestoreRoute = defineRouteContract({
  name: 'memory.restore',
  input: type<{ agentId: string; memoryId: string }>(),
  output: type<MemoryCommandResult>()
})

export const memoryGetSourceSpanRoute = defineRouteContract({
  name: 'memory.getSourceSpan',
  input: type<{ agentId: string; memoryId: string }>(),
  output: type<{
    span: {
      sessionId: string
      entries: Array<{
        entryId: number | null
        timeline?: DimMemorySource
        role: 'user' | 'assistant'
        content: string
        orderSeq: number
      }>
    } | null
  }>()
})

type MemoryDerivationKind = 'merge' | 'reflection' | 'supersede' | 'manual_edit'

export type MemoryLineageCursor = {
  createdAt: number
  memoryId: string
  derivationKind: MemoryDerivationKind
}

export type MemoryImpactPage = {
  items: Array<{ memory: MemoryItem; revision: number }>
  nextCursor: MemoryLineageCursor | null
}

export const memoryGetImpactRoute = defineRouteContract({
  name: 'memory.getImpact',
  input: type<{
    agentId: string
    memoryId: string
    cursor?: MemoryLineageCursor | null
    limit?: number
  }>(),
  output: type<{ page: MemoryImpactPage | null }>()
})

export const memoryArchiveImpactRoute = defineRouteContract({
  name: 'memory.archiveImpact',
  input: type<{
    agentId: string
    memoryId: string
    derivedMemoryId: string
    expectedRevision: number
  }>(),
  output: type<MemoryCommandResult>()
})

export const memoryGetLineageRoute = defineRouteContract({
  name: 'memory.getLineage',
  input: type<{
    agentId: string
    memoryId: string
    direction: 'parents' | 'children'
    cursor?: MemoryLineageCursor | null
    limit?: number
  }>(),
  output: type<{
    page: {
      items: Array<{
        memoryId: string
        derivationKind: MemoryDerivationKind
        createdAt: number
        memory: MemoryItem | null
      }>
      nextCursor: MemoryLineageCursor | null
    } | null
  }>()
})

export const memoryListConflictsRoute = defineRouteContract({
  name: 'memory.listConflicts',
  input: type<{ agentId: string }>(),
  output: type<{
    conflicts: Array<{ challenger: MemoryItem; target: MemoryItem }>
  }>()
})

export const memoryResolveConflictRoute = defineRouteContract({
  name: 'memory.resolveConflict',
  input: type<{
    agentId: string
    challengerId: string
    outcome: 'keep_target' | 'keep_challenger' | 'keep_both'
  }>(),
  output: type<MemoryCommandResult>()
})

export const memoryListPersonaVersionsRoute = defineRouteContract({
  name: 'memory.listPersonaVersions',
  input: type<{ agentId: string }>(),
  output: type<{ versions: MemoryItem[] }>()
})

export const memoryRollbackPersonaRoute = defineRouteContract({
  name: 'memory.rollbackPersona',
  input: type<{ agentId: string; versionId: string }>(),
  output: type<MemoryCommandResult>()
})

export const memoryListPersonaDraftsRoute = defineRouteContract({
  name: 'memory.listPersonaDrafts',
  input: type<{ agentId: string }>(),
  output: type<{ drafts: MemoryItem[] }>()
})

export const memoryApprovePersonaDraftRoute = defineRouteContract({
  name: 'memory.approvePersonaDraft',
  input: type<{ agentId: string; draftId: string }>(),
  output: type<MemoryCommandResult>()
})

export const memoryRejectPersonaDraftRoute = defineRouteContract({
  name: 'memory.rejectPersonaDraft',
  input: type<{ agentId: string; draftId: string }>(),
  output: type<MemoryCommandResult>()
})

export const memorySetPersonaAnchorRoute = defineRouteContract({
  name: 'memory.setPersonaAnchor',
  input: type<{
    agentId: string
    versionId: string
    anchored: boolean
  }>(),
  output: type<MemoryCommandResult>()
})

export const memoryListDirectivesRoute = defineRouteContract({
  name: 'memory.listDirectives',
  input: type<{
    agentId: string
    statuses?: Array<(typeof AGENT_MEMORY_DIRECTIVE_STATUSES)[number]>
    limit?: number
  }>(),
  output: type<{ directives: MemoryDirectiveItem[] }>()
})

export const memoryCreateDirectiveRoute = defineRouteContract({
  name: 'memory.createDirective',
  input: type<{ agentId: string; directive: MemoryDirectiveCreateInput }>(),
  output: type<MemoryDirectiveCommandResult>()
})

export const memoryApproveDirectiveRoute = defineRouteContract({
  name: 'memory.approveDirective',
  input: type<{ agentId: string; directiveId: string }>(),
  output: type<MemoryDirectiveCommandResult>()
})

export const memoryRejectDirectiveRoute = defineRouteContract({
  name: 'memory.rejectDirective',
  input: type<{ agentId: string; directiveId: string }>(),
  output: type<MemoryDirectiveCommandResult>()
})

export const memoryDeleteDirectiveRoute = defineRouteContract({
  name: 'memory.deleteDirective',
  input: type<{ agentId: string; directiveId: string }>(),
  output: type<MemoryCommandResult>()
})

export type MemoryPage = RouteContractOutput<typeof memoryPageRoute>

export type MemorySourceSpan = RouteContractOutput<typeof memoryGetSourceSpanRoute>['span']

export type MemoryLineageDirection = RouteContractInput<typeof memoryGetLineageRoute>['direction']

export type MemoryLineagePage = NonNullable<
  RouteContractOutput<typeof memoryGetLineageRoute>['page']
>

export type MemoryConflictItem = RouteContractOutput<
  typeof memoryListConflictsRoute
>['conflicts'][number]
