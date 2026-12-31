import { BrowserPageStatus } from '../types/browser'
import { ApiEndpointType, ModelType, NEW_API_ENDPOINT_TYPES } from '../model'
import type {
  AttachmentRepresentationPreference,
  EntityId,
  FileMetadataValue,
  ImageGenerationOptions,
  PdfEmbeddedTextCoverage,
  Revision,
  TimestampMs,
  VideoGenerationOptions,
  TtsSettings,
  JsonValue,
  ProviderModelSummary
} from './common'
import type {
  ReasoningEffort,
  ReasoningMode,
  ReasoningVisibility,
  Verbosity
} from '../types/model-db'
import { ConflictStrategy } from '../types/skillSync'
import {
  AGENT_OUTPUT_LIMIT_MAX_CHARS,
  AGENT_OUTPUT_LIMIT_MIN_CHARS
} from '../lib/agentOutputLimits'
import type { ToolMode } from '../toolMode'
import type { OrchestrationPolicy } from '../orchestration/policy'
import type { ProviderCustomHeaders } from '../providerCustomHeaders'
import type { MediaSettingsCapabilities } from '../types/model-capabilities'

export type ThemeMode = 'dark' | 'light' | 'system'

export type LanguageDirection = 'auto' | 'rtl' | 'ltr'

export type ModelSelection = { providerId: string; modelId: string }

export type BuiltinKnowledgeConfig = {
  id: string
  description: string
  embedding: ModelSelection
  rerank?: ModelSelection
  dimensions: number
  normalized: boolean
  chunkSize?: number
  chunkOverlap?: number
  fragmentsNumber: number
  separators?: string[]
  enabled: boolean
}

export type DeepChatAgentModelPreset = ModelSelection & {
  temperature?: number
  contextLength?: number
  maxTokens?: number
  thinkingBudget?: number
  reasoningEffort?: ReasoningEffort
  verbosity?: Verbosity
}

export type ProviderRateLimitStatus = {
  config: { enabled: boolean; qpsLimit: number }
  currentQps: number
  queueLength: number
  lastRequestTime: number
}

export type EmbeddingDimensions = { dimensions: number; normalized: boolean }

export type ModelScopeMcpSyncResult = {
  success?: boolean
  message?: string
  synced?: number
  imported: number
  skipped: number
  errors: string[]
}

export type AcpDebugAction =
  | 'initialize'
  | 'authenticate'
  | 'newSession'
  | 'loadSession'
  | 'sessionList'
  | 'sessionResume'
  | 'sessionClose'
  | 'sessionFork'
  | 'prompt'
  | 'cancel'
  | 'setSessionMode'
  | 'setSessionModel'
  | 'extMethod'
  | 'extNotification'

export type AcpDebugEventEntry = {
  id: string
  kind: 'request' | 'response' | 'notification' | 'permission' | 'lifecycle' | 'stderr' | 'error'
  action: string
  agentId: string
  sessionId?: string
  timestamp: number
  payload?: unknown
  message?: string
}

export type AcpDebugRunResult = {
  status: 'ok' | 'error'
  sessionId?: string
  error?: string
  events: AcpDebugEventEntry[]
}

export type KnowledgeTaskStatus = 'processing' | 'completed' | 'error' | 'paused'

export type KnowledgeFileMessage = {
  id: string
  name: string
  path: string
  mimeType: string
  status: KnowledgeTaskStatus
  uploadedAt: number
  metadata: {
    size: number
    totalChunks: number
    errorReason?: string
    [key: string]: unknown
  }
}

export type KnowledgeFileResult = { data?: KnowledgeFileMessage; error?: string }

export type KnowledgeQueryResult = {
  id: string
  metadata: {
    from: string
    filePath: string
    content: string
    [key: string]: unknown
  }
  distance: number
}

export type KnowledgeFileValidationResult = {
  isSupported: boolean
  mimeType?: string
  adapterType?: string
  error?: string
  suggestedExtensions?: string[]
}

export type KnowledgeFileProgress = {
  fileId: string
  completed: number
  error: number
  total: number
}

export type SkillSyncConflictStrategy = ConflictStrategy

export type SkillSyncExternalSkillInfo = {
  name: string
  description?: string
  path: string
  format: string
  lastModified: Date
  [key: string]: unknown
}

export type SkillSyncExternalSkillInfoInput = {
  name: string
  description?: string
  path: string
  format: string
  lastModified: Date | string | number
  [key: string]: unknown
}

export type SkillSyncScanResult = {
  toolId: string
  toolName: string
  available: boolean
  skillsDir: string
  skills: SkillSyncExternalSkillInfo[]
  error?: string
  [key: string]: unknown
}

export type SkillSyncScanResultInput = {
  toolId: string
  toolName: string
  available: boolean
  skillsDir: string
  skills: SkillSyncExternalSkillInfoInput[]
  error?: string
  [key: string]: unknown
}

export type SkillSyncCanonicalSkill = {
  name: string
  description: string
  instructions: string
  allowedTools?: string[]
  model?: string
  tags?: string[]
  references?: Array<{
    name: string
    content: string
    relativePath: string
    [key: string]: unknown
  }>
  scripts?: Array<{
    name: string
    content: string
    relativePath: string
    [key: string]: unknown
  }>
  source?: {
    tool: string
    originalPath: string
    originalFormat: string
    [key: string]: unknown
  }
  [key: string]: unknown
}

export type SkillSyncImportPreview = {
  skill: SkillSyncCanonicalSkill
  source: SkillSyncExternalSkillInfo
  conflict?: {
    existingSkillName: string
    strategy: SkillSyncConflictStrategy
    [key: string]: unknown
  }
  warnings: string[]
  [key: string]: unknown
}

export type SkillSyncImportPreviewInput = {
  skill: SkillSyncCanonicalSkill
  source: SkillSyncExternalSkillInfoInput
  conflict?: {
    existingSkillName: string
    strategy: SkillSyncConflictStrategy
    [key: string]: unknown
  }
  warnings: string[]
  [key: string]: unknown
}

export type SkillSyncFormatCapabilities = {
  hasFrontmatter: boolean
  supportsName: boolean
  supportsDescription: boolean
  supportsTools: boolean
  supportsModel: boolean
  supportsSubfolders: boolean
  supportsReferences: boolean
  supportsScripts: boolean
  [key: string]: unknown
}

export type SkillSyncExternalToolConfig = {
  id: string
  name: string
  skillsDir: string
  filePattern: string
  format: string
  capabilities: SkillSyncFormatCapabilities
  isProjectLevel?: boolean
  [key: string]: unknown
}

export type SkillSyncNewDiscovery = {
  toolId: string
  toolName: string
  newSkills: SkillSyncExternalSkillInfo[]
  [key: string]: unknown
}

export type SkillSyncNewDiscoveryInput = {
  toolId: string
  toolName: string
  newSkills: SkillSyncExternalSkillInfoInput[]
  [key: string]: unknown
}

export type SkillSyncOperationProgress = {
  current: number
  total: number
  skillName: string
  status: 'success' | 'failed' | 'skipped'
  [key: string]: unknown
}

export type UsageStatsBackfillStatus = {
  status: 'idle' | 'running' | 'completed' | 'failed'
  startedAt: number | null
  finishedAt: number | null
  error: string | null
  updatedAt: number
  processedCount?: number
  durationMs?: number
}

export type UsageDashboardSummary = {
  messageCount: number
  sessionCount: number
  inputTokens: number
  outputTokens: number
  totalTokens: number
  cachedInputTokens: number
  cacheHitRate: number
  mostActiveDay: { date: string | null; messageCount: number }
}

export type UsageDashboardCalendarDay = {
  date: string
  messageCount: number
  inputTokens: number
  outputTokens: number
  totalTokens: number
  cachedInputTokens: number
  level: 0 | 1 | 2 | 3 | 4
}

export type UsageDashboardBreakdownItem = {
  id: string
  label: string
  messageCount: number
  inputTokens: number
  outputTokens: number
  totalTokens: number
  cachedInputTokens: number
}

export type UsageDashboardCategoryItem = {
  id: 'chat' | 'compaction'
  eventCount: number
  knownUsageCount: number
  unknownUsageCount: number
  inputTokens: number
  outputTokens: number
  totalTokens: number
}

export type UsageDashboardData = {
  recordingStartedAt: number | null
  backfillStatus: UsageStatsBackfillStatus
  summary: UsageDashboardSummary
  calendar: UsageDashboardCalendarDay[]
  providerBreakdown: UsageDashboardBreakdownItem[]
  modelBreakdown: UsageDashboardBreakdownItem[]
  categoryBreakdown: UsageDashboardCategoryItem[]
}

export type UsageDashboardDataInput = {
  recordingStartedAt: number | null
  backfillStatus: UsageStatsBackfillStatus
  summary: UsageDashboardSummary
  calendar: UsageDashboardCalendarDay[]
  providerBreakdown: UsageDashboardBreakdownItem[]
  modelBreakdown: UsageDashboardBreakdownItem[]
  categoryBreakdown?: UsageDashboardCategoryItem[]
}

export type LlmProvider = {
  id: string
  capabilityProviderId?: string
  name: string
  apiType: string
  apiKey: string
  copilotClientId?: string
  baseUrl: string
  customHeaders?: ProviderCustomHeaders
  models?: ProviderModelSummary[]
  customModels?: ProviderModelSummary[]
  enable: boolean
  enabledModels?: string[]
  disabledModels?: string[]
  custom?: boolean
  oauthToken?: string
  websites?: {
    official: string
    apiKey: string
    name?: string
    icon?: string
    docs?: string
    models?: string
    defaultBaseUrl?: string
  }
  rateLimit?: { enabled: boolean; qpsLimit: number }
  rateLimitConfig?: { enabled: boolean; qpsLimit: number }
  credential?: {
    authMode?: 'accessKeys' | 'profile'
    accessKeyId: string
    secretAccessKey: string
    region?: string
    profile?: string
  }
  projectId?: string
  location?: string
  accountPrivateKey?: string
  accountClientEmail?: string
  apiVersion?: 'v1' | 'v1beta1'
  endpointMode?: 'standard' | 'express'
  [key: string]: unknown
}

export type LlmProviderSummary = {
  [P in keyof LlmProvider as Exclude<
    P,
    'models' | 'customModels' | 'enabledModels' | 'disabledModels'
  >]: LlmProvider[P]
}

export type FileItem = {
  id: string
  name: string
  type: string
  size?: number
  path: string
  description?: string
  content?: string
  createdAt?: number
  updatedAt?: number
  [key: string]: unknown
}

export type PromptParameter = {
  name: string
  description?: string
  required: boolean
}

export type PromptMessage = { role: string; content: { text: string } }

export type Prompt = {
  id: string
  name: string
  description: string
  content?: string
  parameters?: PromptParameter[]
  files?: FileItem[]
  messages?: PromptMessage[]
  enabled?: boolean
  source?: 'local' | 'imported' | 'builtin'
  createdAt?: number
  updatedAt?: number
  [key: string]: unknown
}

export type SystemPrompt = {
  id: string
  name: string
  content: string
  isDefault?: boolean
  createdAt?: number
  updatedAt?: number
  [key: string]: unknown
}

export type ShortcutKeySetting = Record<string, string>

export type ReasoningPortrait = {
  supported?: boolean
  defaultEnabled?: boolean
  mode?: ReasoningMode
  budget?: {
    default?: number
    min?: number
    max?: number
    auto?: number
    off?: number
    unit?: string
  }
  effort?: ReasoningEffort
  effortOptions?: ReasoningEffort[]
  verbosity?: Verbosity
  verbosityOptions?: Verbosity[]
  level?: string
  levelOptions?: string[]
  interleaved?: boolean
  summaries?: boolean
  visibility?: ReasoningVisibility
  continuation?: string[]
  notes?: string[]
  [key: string]: unknown
}

type NumberRequestParameterPolicy =
  { mode: 'passthrough' } | { mode: 'fixed'; value: number } | { mode: 'omit' }

type BooleanRequestParameterPolicy =
  { mode: 'passthrough' } | { mode: 'fixed'; value: boolean } | { mode: 'omit' }

export type ModelCapabilities = {
  identity:
    | {
        providerId: string
        requestModelId: string
        catalogMatched: true
        catalogModelId: string
      }
    | {
        providerId: string
        requestModelId: string
        catalogMatched: false
        catalogModelId: null
      }
  mediaSettings: MediaSettingsCapabilities
  defaultToolMode?: ToolMode
  requestPolicy: {
    temperature: NumberRequestParameterPolicy
    topP: NumberRequestParameterPolicy
    reasoning: BooleanRequestParameterPolicy
  }
  supportsAudioInput: boolean
  supportsReasoning: boolean
  reasoningPortrait: ReasoningPortrait | null
  thinkingBudgetRange: {
    min?: number
    max?: number
    default?: number
    minOutputTokens?: number
    minOutputTokensForEffort?: number
  }
  supportsSearch: boolean
  searchExecution?: 'provider'
  searchDefaults: {
    default?: boolean
    forced?: boolean
    strategy?: 'turbo' | 'max'
  }
  supportsTemperatureControl: boolean
  temperatureCapability: boolean | null
  supportsReasoningEffort: boolean
  reasoningEffortDefault?: ReasoningEffort
  supportsVerbosity: boolean
  verbosityDefault?: Verbosity
}

export type ModelConfig = {
  maxTokens: number
  contextLength: number
  temperature?: number
  topP?: number
  vision: boolean
  speechRecognition?: boolean
  functionCall: boolean
  reasoning: boolean
  type: ModelType
  isUserDefined?: boolean
  derivedMaxTokens?: boolean
  thinkingBudget?: number
  reasoningEffort?: ReasoningEffort
  reasoningVisibility?: ReasoningVisibility
  verbosity?: Verbosity
  maxCompletionTokens?: number
  conversationId?: string
  apiEndpoint?: ApiEndpointType
  endpointType?: (typeof NEW_API_ENDPOINT_TYPES)[number]
  ownedBy?: string
  enableSearch?: boolean
  forcedSearch?: boolean
  searchStrategy?: 'turbo' | 'balanced' | 'precise'
  imageGeneration?: ImageGenerationOptions
  videoGeneration?: VideoGenerationOptions
  tts?: TtsSettings
  [key: string]: unknown
}

export type ProviderModelConfigEntry = { modelId: string; config: ModelConfig }

export type ModelConfigExportEntry = {
  id: string
  providerId: string
  config: ModelConfig
  source?: 'user' | 'provider' | 'system'
}

export type ModelStatusMap = Record<string, boolean>

export type ProviderModelCatalog = {
  providerModels: ProviderModelSummary[]
  customModels: ProviderModelSummary[]
  dbProviderModels: ProviderModelSummary[]
  modelStatusMap: ModelStatusMap
}

export type ProviderCatalogStatus = 'unknown' | 'fresh' | 'stale' | 'refreshing' | 'error'

export type ProviderCatalogSource =
  'remote' | 'provider-db' | 'config' | 'runtime' | 'ollama' | 'acp'

export type ProviderCatalogErrorCode =
  | 'auth'
  | 'forbidden'
  | 'not-found'
  | 'timeout'
  | 'network'
  | 'http'
  | 'invalid-response'
  | 'unknown'

export type ProviderCatalogSnapshot = {
  providerId: EntityId
  revision: Revision
  status: ProviderCatalogStatus
  fetchedAt: TimestampMs | null
  source: ProviderCatalogSource
  lastErrorCode: ProviderCatalogErrorCode | null
  models: ProviderModelSummary[]
}

export type ProviderCatalogRefreshResult = {
  providerId: EntityId
  status: 'ok' | 'not-modified' | 'failed' | 'superseded'
  revision: Revision
  fetchedAt: TimestampMs | null
  added: string[]
  removed: string[]
  updated: string[]
  errorCode: ProviderCatalogErrorCode | null
}

export type AcpConfigOptionValue = {
  value: string
  label: string
  description?: string | null
  groupId?: string | null
  groupLabel?: string | null
  [key: string]: unknown
}

export type AcpConfigOption = {
  id: string
  label: string
  description?: string | null
  type: 'select' | 'boolean'
  category?: string | null
  currentValue: string | boolean
  options?: AcpConfigOptionValue[]
  [key: string]: unknown
}

export type AcpConfigState = { source: 'configOptions' | 'legacy'; options: AcpConfigOption[] }

export type OllamaModel = {
  name: string
  model?: string
  size: number
  digest: string
  modified_at: string | Date
  runtimeContextLength?: number
  details: {
    format: string
    family: string
    families?: string[]
    parameter_size: string
    quantization_level: string
    [key: string]: unknown
  }
  model_info?: {
    context_length?: number
    embedding_length?: number
    vision?: { embedding_length: number; [key: string]: unknown }
    general?: {
      architecture?: string
      file_type?: string
      parameter_count?: number
      quantization_version?: number
      [key: string]: unknown
    }
    [key: string]: unknown
  }
  capabilities?: string[]
  [key: string]: unknown
}

export type McpServerConfig = {
  type?: string
  enabled?: boolean
  command?: string
  args?: string[]
  name?: string
  env?: Record<string, unknown>
  [key: string]: unknown
}

export type AcpAgentConfig = {
  id: string
  name: string
  description?: string
  icon?: string
  command?: string
  args?: string[]
  [key: string]: unknown
}

export type DeepChatAgentConfig = {
  autoCompactionEnabled?: boolean
  autoCompactionTriggerThreshold?: number
  autoCompactionRetainRecentPairs?: number
  defaultModelPreset?: DeepChatAgentModelPreset | null
  assistantModel?: ModelSelection | null
  judgmentModel?: ModelSelection | null
  visionModel?: ModelSelection | null
  imageGenerationModel?: ModelSelection | null
  systemPrompt?: string
  permissionMode?: 'default' | 'auto_approve' | 'full_access'
  defaultToolMode?: ToolMode | null
  disabledAgentTools?: string[]
  enabledSkillNames?: string[] | null
  enabledMcpServerIds?: string[] | null
  subagentEnabled?: boolean
  defaultOrchestrationPolicy?: OrchestrationPolicy
  defaultProjectPath?: string | null
  readFileAutoTruncateChars?: number
  toolOutputInlineChars?: number
  commandOutputInlineChars?: number
  [key: string]: unknown
}

export type ConfigValue = boolean | number | string | null | JsonValue

export type PreparedMessageFile = {
  name: string
  path: string
  type?: string
  size?: number
  content?: string
  mimeType?: string
  token?: number
  thumbnail?: string
  metadata?: Record<string, FileMetadataValue>
  pdfTextCoverage?: PdfEmbeddedTextCoverage
  requestedRepresentation?: AttachmentRepresentationPreference
}

export type DeviceInfo = {
  accessibilitySupportEnabled?: boolean
  platform: string
  arch: string
  cpuModel: string
  totalMemory: number
  osVersion: string
  osVersionMetadata: Array<{ name: string; build: number }>
}

export type Project = {
  path: string
  name: string
  icon: string | null
  lastAccessedAt: number
  exists: boolean
}

export type EnvironmentSummary = {
  path: string
  name: string
  sessionCount: number
  lastUsedAt: number
  isTemp: boolean
  exists: boolean
  status: 'active' | 'archived' | 'removed'
  sortOrder: number
  archivedAt: number | null
  removedAt: number | null
}

export type WorkspaceInvalidationKind = 'fs' | 'git' | 'full'

export type WorkspaceInvalidationSource = 'watcher' | 'fallback' | 'lifecycle'

export type WorkspaceWatchHealth = 'healthy' | 'degraded' | 'failed'

export type WorkspaceWatchMode = 'native' | 'snapshot-polling' | 'git-metadata-polling'

export type WorkspaceWatchStatusReason =
  | 'ready'
  | 'native-error'
  | 'utility-exit'
  | 'fallback-started'
  | 'overflow'
  | 'root-deleted'
  | 'shutdown'

export type WorkspaceFilePreviewKind =
  'text' | 'markdown' | 'html' | 'pdf' | 'svg' | 'image' | 'binary'

export type WorkspaceGitChangeType =
  'modified' | 'added' | 'deleted' | 'renamed' | 'copied' | 'untracked' | 'ignored' | 'unmerged'

export type WorkspaceFileNode = {
  name: string
  path: string
  isDirectory: boolean
  children?: Array<{
    name: string
    path: string
    isDirectory: boolean
    children?: unknown[]
    expanded?: boolean
  }>
  expanded?: boolean
}

export type WorkspaceFileOpenApp = {
  id: string
  name: string
  kind: 'editor' | 'terminal'
  iconDataUrl?: string
}

export type WorkspaceFileMetadata = {
  fileName: string
  fileSize: number
  fileDescription?: string
  fileCreated: Date
  fileModified: Date
}

export type WorkspaceFileMetadataInput = {
  fileName: string
  fileSize: number
  fileDescription?: string
  fileCreated: Date | string | number
  fileModified: Date | string | number
}

export type WorkspaceFilePreview = {
  path: string
  relativePath: string
  name: string
  mimeType: string
  kind: WorkspaceFilePreviewKind
  content: string
  previewUrl?: string
  thumbnail?: string
  language?: string | null
  metadata: WorkspaceFileMetadata
}

export type WorkspaceFilePreviewInput = {
  path: string
  relativePath: string
  name: string
  mimeType: string
  kind: WorkspaceFilePreviewKind
  content: string
  previewUrl?: string
  thumbnail?: string
  language?: string | null
  metadata: WorkspaceFileMetadataInput
}

export type WorkspaceGitFileChange = {
  path: string
  relativePath: string
  previousPath?: string | null
  stagedStatus: string | null
  unstagedStatus: string | null
  type: WorkspaceGitChangeType
}

export type WorkspaceGitState = {
  workspacePath: string
  branch: string | null
  ahead: number
  behind: number
  changes: WorkspaceGitFileChange[]
}

export type WorkspaceGitDiff = {
  workspacePath: string
  filePath: string | null
  relativePath: string | null
  staged: string
  unstaged: string
}

export type WorkspaceLinkedFileResolution = {
  path: string
  name: string
  relativePath: string
  workspaceRoot: string | null
}

export type BrowserPageInfo = {
  id: string
  url: string
  title?: string
  favicon?: string
  status: BrowserPageStatus
  createdAt: number
  updatedAt: number
}

export type YoBrowserStatus = {
  initialized: boolean
  page: BrowserPageInfo | null
  canGoBack: boolean
  canGoForward: boolean
  visible: boolean
  loading: boolean
  owner?: 'agent' | 'user'
  agentRunId?: string
}

export type Rectangle = {
  x: number
  y: number
  width: number
  height: number
}

export type WindowState = {
  windowId: number | null
  exists: boolean
  isMaximized: boolean
  isFullScreen: boolean
  isFocused: boolean
}
