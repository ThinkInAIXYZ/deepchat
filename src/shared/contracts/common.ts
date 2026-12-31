import type { SessionReference } from '../sessionReferences'
import type { OrchestrationPolicy } from '../orchestration/policy'
import { ModelType, NEW_API_ENDPOINT_TYPES } from '../model'
import type { Agent } from '../types/agent-interface'
import type { ReasoningEffort, ReasoningVisibility, Verbosity } from '../types/model-db'
import {
  OPENAI_IMAGE_GENERATION_BACKGROUND_VALUES,
  IMAGE_GENERATION_MODERATION_VALUES,
  IMAGE_GENERATION_OUTPUT_FORMAT_VALUES,
  IMAGE_GENERATION_QUALITY_VALUES
} from '../imageGenerationSettings'
import { TTS_RESPONSE_FORMAT_VALUES } from '../ttsSettings'
import {
  ATTACHMENT_FALLBACK_POLICIES,
  ATTACHMENT_PREPARATION_ACTIONS,
  ATTACHMENT_PREPARATION_STATUSES,
  ATTACHMENT_REPRESENTATION_PREFERENCES,
  ATTACHMENT_UNAVAILABLE_REASONS
} from '../types/attachment'
import type { LiveDelegationSubagentContext } from '../orchestration/liveDelegation'
import type { ToolMode } from '../toolMode'
import type { JsonValue, TimestampMs } from './json'

export {
  defineEventContract,
  defineRouteContract,
  type,
  type EventContract,
  type EventContractPayload,
  type RouteContract,
  type RouteContractInput,
  type RouteContractOutput,
  type TypeMarker
} from './contract'

export { isJsonValue, type JsonValue, type TimestampMs } from './json'

export type EntityId = string

export type SubmissionId = string

export type Revision = number

export type ToolCallImagePreview = {
  id: string
  data?: string | null
  mimeType: string
  title?: string
  source: 'tool_output' | 'file_read' | 'screenshot' | 'mcp_image'
}

export type FileMetadataValue = JsonValue | Date

export type ImageGenerationOptions = {
  size?: string
  quality?: (typeof IMAGE_GENERATION_QUALITY_VALUES)[number]
  outputFormat?: (typeof IMAGE_GENERATION_OUTPUT_FORMAT_VALUES)[number]
  outputCompression?: number
  background?: (typeof OPENAI_IMAGE_GENERATION_BACKGROUND_VALUES)[number]
  moderation?: (typeof IMAGE_GENERATION_MODERATION_VALUES)[number]
}

export type VideoGenerationOptions = {
  seconds?: string
  size?: string
  ratio?: string
  duration?: number
  resolution?: string
  watermark?: boolean
  generateAudio?: boolean
  inputReference?: string | { data: string; mimeType?: string }
  references?: Array<{
    type: 'image' | 'video' | 'audio'
    url?: string
    data?: string
    mimeType?: string
  }>
}

export type TtsSettings = {
  voice?: string
  responseFormat?: (typeof TTS_RESPONSE_FORMAT_VALUES)[number]
  speed?: number
  instructions?: string
}

export type AppError = {
  code: string
  message: string
  retriable: boolean
  details?: Record<string, JsonValue>
}

export type AppErrorInput = {
  code: string
  message: string
  retriable?: boolean
  details?: Record<string, JsonValue>
}

export type PermissionMode = 'default' | 'auto_approve' | 'full_access'

export type SessionStatus = 'idle' | 'generating' | 'error'

export type SessionKind = 'regular' | 'subagent'

export type AgentType = 'deepchat' | 'acp'

export type AgentSource = 'builtin' | 'manual' | 'registry'

export type SessionCompactionBoundaryReason = 'summary_unavailable' | 'summary_rejected_larger'

export type SessionCompactionState = {
  status: 'idle' | 'compacting' | 'compacted'
  cursorOrderSeq: number
  summaryUpdatedAt: TimestampMs | null
  boundaryReason: SessionCompactionBoundaryReason | null
}

export type SessionCompactionStateInput = {
  status: 'idle' | 'compacting' | 'compacted'
  cursorOrderSeq: number
  summaryUpdatedAt: TimestampMs | null
  boundaryReason?: SessionCompactionBoundaryReason | null
}

export type DimTimelinePosition = {
  sessionId: string
  branchId: string
  sequence: string
  eventId?: string
}

export type SessionCompactionSnapshot = {
  state: SessionCompactionState
  emitSeq: number
  latestAnchorEntryId: number | null
  timeline?: DimTimelinePosition
}

export type SessionCompactionSnapshotInput = {
  state: SessionCompactionStateInput
  emitSeq: number
  latestAnchorEntryId: number | null
  timeline?: DimTimelinePosition
}

type SessionContextOccupancyEvidence = {
  source: 'provider' | 'estimated'
  occupiedTokens: number
  contextWindowTokens: number
  requestSeq: number | null
  manifestEntryId: number | null
  providerAttemptEntryId: number | null
  measuredAt: TimestampMs
  timeline?: DimTimelinePosition
}

export type SessionContextOccupancySnapshot =
  | (SessionContextOccupancyEvidence & { freshness: 'current' | 'stale' })
  | {
      freshness: 'unavailable'
      source: null
      occupiedTokens: null
      contextWindowTokens: null
      requestSeq: null
      manifestEntryId: null
      providerAttemptEntryId: null
      measuredAt: null
    }

export type DeepChatSubagentMeta = {
  slotId: EntityId
  displayName: string
  targetAgentId?: EntityId | null
  liveDelegation?: LiveDelegationSubagentContext
} | null

export type SessionGenerationSettings = {
  systemPrompt: string
  temperature: number
  topP?: number
  contextLength: number
  maxTokens: number
  timeout: number
  thinkingBudget?: number
  reasoningEffort?: ReasoningEffort
  reasoningVisibility?: ReasoningVisibility
  verbosity?: Verbosity
  imageGeneration?: ImageGenerationOptions
  videoGeneration?: VideoGenerationOptions
}

export type SessionGenerationSettingsPatch = Partial<SessionGenerationSettings>

export type AttachmentRepresentationPreference =
  (typeof ATTACHMENT_REPRESENTATION_PREFERENCES)[number]

export type AttachmentFallbackPolicy = (typeof ATTACHMENT_FALLBACK_POLICIES)[number]

export type AttachmentUnavailableReason = (typeof ATTACHMENT_UNAVAILABLE_REASONS)[number]

export type AttachmentPreparationSummary = {
  status: (typeof ATTACHMENT_PREPARATION_STATUSES)[number]
  issues: Array<{ attachmentIndex: number; reason: AttachmentUnavailableReason }>
  suggestedActions: Array<(typeof ATTACHMENT_PREPARATION_ACTIONS)[number]>
}

export type PdfEmbeddedTextCoverage = {
  routingRevision: string
  pageCount: number
  substantivePageCount: number
  lowTextPageCount: number
  lowTextPageSamples: number[]
  hasEmbeddedText: boolean
}

type AttachmentDocumentPageSpan = {
  pageNumber: number
  start: number
  end: number
  complete: boolean
}

type AttachmentDocumentOcrSnapshot = {
  pageSpans: AttachmentDocumentPageSpan[]
  sourcePageCountHint?: number
  includedThroughPage: number
  includedThroughPageComplete: boolean
  artifactTermination: 'request_complete' | 'stopped_by_output_limit' | 'resource_limited'
  generationOutputLimitReached: boolean
  embeddedTextCoverage?: PdfEmbeddedTextCoverage
}

export type AttachmentResolvedRepresentation =
  | { kind: 'image' }
  | { kind: 'embedded_text' }
  | {
      kind: 'ocr_text'
      text: string
      tokenCount: number
      truncated: boolean
      document?: AttachmentDocumentOcrSnapshot
    }
  | { kind: 'unavailable'; reason: AttachmentUnavailableReason }

export type MessageFile = {
  name: string
  path: string
  type?: string
  size?: number
  content?: string
  mimeType?: string
  token?: number
  thumbnail?: string
  metadata?: Record<string, unknown>
  pdfTextCoverage?: PdfEmbeddedTextCoverage
  requestedRepresentation?: AttachmentRepresentationPreference
}

export type UserMessageInlineItem =
  | {
      type: 'skill'
      offset: number
      skillName: string
    }
  | {
      type: 'file'
      offset: number
      fileName: string
      filePath: string
      mimeType?: string
    }
  | {
      type: 'file-reference'
      offset: number
      filePath: string
      relativePath: string
    }
  | (SessionReference & { type: 'session'; offset: number })

export type SendMessageInput = {
  text: string
  files?: MessageFile[]
  search?: boolean
  activeSkills?: string[]
  skillProjectDir?: string | null
  inlineItems?: UserMessageInlineItem[]
  attachmentFallbackPolicy?: AttachmentFallbackPolicy
}

export type ToolInteractionResponse =
  | {
      kind: 'permission'
      granted: boolean
      remember?: true
      optionId?: string
      cancelled?: true
      permissionRequestId?: string
    }
  | {
      kind: 'question_option'
      optionLabel: string
      answers?: Array<{
        questionId: string
        selected: string[]
        custom?: string
      }>
    }
  | { kind: 'question_custom'; answerText: string }
  | { kind: 'question_other' }

export type ToolInteractionResult = {
  resumed?: boolean
  waitingForUserMessage?: boolean
  handledInline?: boolean
}

export type ProviderModelSummary = {
  id: string
  name: string
  group: string
  providerId: string
  enabled?: boolean
  isCustom?: boolean
  vision?: boolean
  functionCall?: boolean
  reasoning?: boolean
  reasoningEffortOptions?: ReasoningEffort[]
  enableSearch?: boolean
  type?: ModelType
  contextLength?: number
  maxTokens?: number
  description?: string
  supportedEndpointTypes?: Array<(typeof NEW_API_ENDPOINT_TYPES)[number]>
  selectableEndpointTypes?: Array<(typeof NEW_API_ENDPOINT_TYPES)[number]>
  endpointType?: (typeof NEW_API_ENDPOINT_TYPES)[number]
  ownedBy?: string
}

export type SessionWithState = {
  id: EntityId
  agentId: EntityId
  title: string
  projectDir: string | null
  isPinned: boolean
  isDraft?: boolean
  sessionKind: SessionKind
  parentSessionId?: EntityId | null
  subagentMeta?: DeepChatSubagentMeta
  orchestrationPolicy: OrchestrationPolicy
  toolModeOverride: ToolMode | null
  createdAt: TimestampMs
  updatedAt: TimestampMs
  revision?: Revision
  metadata?:
    | {
        source: 'cron_job'
        cronJobId: EntityId
        cronJobRunId: EntityId
        scheduledAt: TimestampMs
      }
    | { source: 'cli_run' }
    | null
  status: SessionStatus
  providerId: string
  modelId: string
}

export type SessionWithStateInput = {
  id: EntityId
  agentId: EntityId
  title: string
  projectDir: string | null
  isPinned: boolean
  isDraft?: boolean
  sessionKind: SessionKind
  parentSessionId?: EntityId | null
  subagentMeta?: DeepChatSubagentMeta
  orchestrationPolicy: OrchestrationPolicy
  toolModeOverride?: ToolMode | null
  createdAt: TimestampMs
  updatedAt: TimestampMs
  revision?: Revision
  metadata?:
    | {
        source: 'cron_job'
        cronJobId: EntityId
        cronJobRunId: EntityId
        scheduledAt: TimestampMs
      }
    | { source: 'cli_run' }
    | null
  status: SessionStatus
  providerId: string
  modelId: string
}

export type SessionListItem = Omit<SessionWithState, 'providerId' | 'modelId'>

export type SessionListItemInput = Omit<SessionWithStateInput, 'providerId' | 'modelId'>

export type ActiveSessionSummary = SessionWithState

export type ActiveSessionSummaryInput = SessionWithStateInput

export type SessionPageCursor = { updatedAt: TimestampMs; id: EntityId }

export type MessagePageCursor = { orderSeq: number; id: EntityId }

export type AgentBootstrapItem = {
  id: EntityId
  name: string
  type: AgentType
  agentType?: AgentType
  enabled: boolean
  protected?: boolean
  icon?: string
  description?: string
  source?: AgentSource
  avatar?: Agent['avatar']
}

export type StartupBootstrapShell = {
  startupRunId: string
  activeSessionId: EntityId | null
  activeSession?: SessionListItem | null
  agents: AgentBootstrapItem[]
  defaultProjectPath: string | null
  defaultChatWorkspacePath?: string | null
}

export type StartupBootstrapShellInput = {
  startupRunId: string
  activeSessionId: EntityId | null
  activeSession?: SessionListItemInput | null
  agents: AgentBootstrapItem[]
  defaultProjectPath: string | null
  defaultChatWorkspacePath?: string | null
}

export type StartupWorkloadTarget = 'main' | 'settings'

export type StartupWorkloadPhase = 'interactive' | 'deferred' | 'background'

export type StartupWorkloadState = 'pending' | 'running' | 'completed' | 'failed' | 'cancelled'

export type StartupWorkloadTaskId =
  | 'main.bootstrap'
  | 'main.session.firstPage'
  | 'main.provider.warmup'
  | 'settings.providers.summary'
  | 'settings.provider.models'
  | 'settings.ollama'
  | 'settings.skills.catalog'
  | 'settings.skills.syncScan'
  | 'settings.mcp.runtime'
  | 'settings.remote.runtime'

export type StartupWorkloadTask = {
  id: StartupWorkloadTaskId
  phase: StartupWorkloadPhase
  state: StartupWorkloadState
  labelKey: string
  progress?: number
  startedAt?: TimestampMs
  updatedAt?: TimestampMs
}

export type StartupWorkloadChangedPayload = {
  startupRunId: string
  target: StartupWorkloadTarget
  tasks: StartupWorkloadTask[]
}

export type ChatMessageRecord = {
  id: EntityId
  sessionId: EntityId
  orderSeq: number
  role: 'user' | 'assistant'
  content: string
  status: 'pending' | 'sent' | 'error'
  isContextEdge: number
  metadata: string
  traceCount?: number
  hasNestedExecutionAudit?: boolean
  createdAt: TimestampMs
  updatedAt: TimestampMs
}

export type ChatMessagePageResult = {
  messages: ChatMessageRecord[]
  nextCursor: MessagePageCursor | null
  hasMore: boolean
}

export type AssistantMessageBlock = {
  id?: EntityId
  type:
    | 'content'
    | 'search'
    | 'reasoning_content'
    | 'plan'
    | 'error'
    | 'tool_call'
    | 'action'
    | 'image'
  content?: string
  status: 'pending' | 'success' | 'error' | 'loading' | 'granted' | 'denied'
  timestamp: TimestampMs
  reasoning_time?: number | { start: TimestampMs; end: TimestampMs }
  image_data?: { data: string; mimeType: string }
  tool_call?: {
    id?: EntityId
    name?: string
    params?: string
    response?: string
    imagePreviews?: ToolCallImagePreview[]
    server_name?: string
    server_icons?: string
    server_description?: string
    mcpResult?: {
      schemaVersion: 1
      serverId: string
      configGeneration: number
      bindingHash: string
      toolName: string
      isError?: boolean
      content?: JsonValue[]
      structuredContent?: JsonValue
      meta?: Record<string, JsonValue>
      app?: {
        schemaVersion: 1
        serverId: string
        configGeneration: number
        bindingHash: string
        serverName: string
        toolName: string
        resourceUri: string
        resourceMimeType: 'text/html;profile=mcp-app'
      }
      modelContext?: {
        content?: JsonValue[]
        structuredContent?: Record<string, JsonValue>
        approvedHash?: string
      }
      truncated?: {
        content?: boolean
        structuredContent?: boolean
        meta?: boolean
        binaryContentOmitted?: boolean
      }
    }
    htmlRender?: {
      schemaVersion: 1
      title: string
      height?: number
      panelId?: string
    }
  }
  extra?: Record<string, JsonValue>
  action_type?: 'tool_call_permission' | 'question_request' | 'rate_limit'
}
