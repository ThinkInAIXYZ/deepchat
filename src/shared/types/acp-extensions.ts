import type { AssistantMessageBlock } from './agent-interface'

export type Cost = {
  amount: number
  currency: string
}

export type LodyVersionOneCapability = {
  version: 1
}

export type LodySteeringCapability = LodyVersionOneCapability & {
  transport: 'request' | 'prompt'
  upstreamTurn: 'same' | 'handoff'
  configPolicy: 'active' | 'apply'
}

export type LodyGoalAction = 'set' | 'pause' | 'resume' | 'clear'

export type LodyGoalCapability = LodyVersionOneCapability & {
  actions: readonly LodyGoalAction[]
  controlActions?: readonly LodyGoalAction[]
  promptActions?: readonly LodyGoalAction[]
}

export type LodySubagentCapability = LodyVersionOneCapability & {
  lifecycle: true
  list?: true
  cancel?: true
  output?: true
}

export type LodyTaskCapability = LodyVersionOneCapability & {
  background?: true
  scheduled?: true
}

export type LodyRateLimitsCapability = LodyVersionOneCapability & {
  query?: true
}

export type LodyExtensionCapabilities = {
  subagentEvents?: LodyVersionOneCapability
  sessionTitle?: LodyVersionOneCapability
  usage?: LodyVersionOneCapability
  rateLimits?: LodyRateLimitsCapability
  forkAtTurn?: LodyVersionOneCapability
  steering?: LodySteeringCapability
  tasks?: LodyTaskCapability
  subagents?: LodySubagentCapability
  goal?: LodyGoalCapability
  compaction?: LodyVersionOneCapability
  sessionHistory?: LodyVersionOneCapability
  worktreeProject?: LodyVersionOneCapability
}

export type RateLimitWindow = {
  label?: string
  usedPercent: number
  windowDurationSeconds: number | null
  resetsAtEpochSeconds: number | null
}

export type RateLimitWallet = {
  balanceCents: number
  totalCents: number
  monthlyChargeLimitEnabled: boolean
  monthlyChargeLimitCents: number
  monthlyUsedCents: number
  currency: string
}

export type RateLimitScope = {
  providerId: string
  accountId?: string
  modelId?: string
}

export type RateLimit = {
  limitId: string
  scope: RateLimitScope
  limitName?: string | null
  planName?: string | null
  windows: RateLimitWindow[]
  wallet?: RateLimitWallet | null
}

export type RateLimitsSnapshot = {
  rateLimits: RateLimit[]
  fetchedAtEpochSeconds?: number
}

export type LodyActivityKind = 'context_compaction' | 'retry'

export type LodyActivityMeta = {
  version: 1
  kind: LodyActivityKind
  automatic?: boolean
  usedTokensBefore?: number
  usedTokensAfter?: number
  durationMs?: number
  failureReason?: string
}

export type LodyTaskKind = 'subagent' | 'background' | 'scheduled'
export type LodyTaskStatus = 'pending' | 'in_progress' | 'completed' | 'failed'

export type LodyTaskUsage = {
  totalTokens?: number
  toolUses?: number
  durationMs?: number
}

export type LodyTaskMeta = {
  version: 1
  taskId: string
  kind: LodyTaskKind
  status: LodyTaskStatus
  description?: string
  actor?: string
  parentTaskId?: string
  parentToolCallId?: string
  modelId?: string
  startedAtEpochSeconds?: number
  endedAtEpochSeconds?: number
  summary?: string
  error?: string
  lastToolName?: string
  usage?: LodyTaskUsage
  skipTranscript?: boolean
}

export type LodyGoalStatus = 'active' | 'paused' | 'blocked' | 'limited' | 'complete'

export type LodyGoalSnapshot = {
  objective: string
  status: LodyGoalStatus
  iterations?: number
  lastReason?: string | null
  createdAtEpochSeconds?: number
  updatedAtEpochSeconds?: number
  tokenBudget?: number | null
  tokensUsed?: number
  timeUsedSeconds?: number
}

export type LodySubagentTask = {
  taskId: string
  description: string
  status: 'running' | 'completed' | 'failed' | 'timed_out' | 'killed' | 'lost'
  agentId?: string
  subagentType?: string
  modelId?: string
  thinkingEffort?: string
  startedAtEpochSeconds: number
  endedAtEpochSeconds: number | null
  stopReason?: string
}

export type LodyNotice = {
  level: 'info' | 'warning' | 'error'
  message: string
  source?: string
}

export type ModelUsage = {
  inputTokens: number
  outputTokens: number
  cacheReadInputTokens: number
  cacheCreationInputTokens?: number
  reasoningOutputTokens?: number
  webSearchRequests?: number
  costUSD?: number
  contextWindow?: number
}

export type LodySubagentState =
  | 'pending'
  | 'running'
  | 'completed'
  | 'failed'
  | 'cancelled'
  | 'unknown'

export type LodySubagentSupport = {
  stream: Array<'text' | 'thought' | 'tool' | 'plan'>
  progress: boolean
  outputRead: 'none' | 'live_tail' | 'final_tail'
  cancel: boolean
}

export type LodySubagentSnapshot = {
  state: LodySubagentState
  parentRunId?: string | null
  parentToolCallId?: string
  name?: string
  description?: string
  modelId?: string
  startedAtEpochSeconds?: number
  endedAtEpochSeconds?: number
  summary?: string
  outputIncomplete?: true
  reason?: {
    code: 'error' | 'timeout' | 'cancelled' | 'disconnected' | 'lost'
    message?: string
  }
  support: LodySubagentSupport
}

export type LodySubagentProgress = {
  summary?: string | null
  lastToolName?: string | null
  toolsUsed?: string[] | null
  durationMs?: number | null
  turnCount?: number | null
  toolCallCount?: number | null
  errorCount?: number | null
  totalTokens?: number | null
  contextTokens?: number | null
  contextWindowTokens?: number | null
  contextUsagePercent?: number | null
}

export type AcpUsageLedger = {
  scopes: Record<string, Record<string, ModelUsage>>
  modelUsage: Record<string, ModelUsage>
  total: ModelUsage
  latest?: ModelUsage
  incomplete: boolean
  unscopedConnectionId?: string
  inheritedBaseline?: Record<string, ModelUsage>
  sinceFork?: ModelUsage
}

export type AcpSubagentRun = {
  runId: string
  snapshot?: LodySubagentSnapshot
  progress?: LodySubagentProgress
  blocks: AssistantMessageBlock[]
  outputIncomplete?: boolean
  taskId?: string
}

export type AcpExtensionState = {
  version: 1
  revision: number
  connectionId: string
  remoteSessionId: string
  connected: boolean
  capabilities: LodyExtensionCapabilities
  inheritedUsageUnknown?: boolean
  history?: AcpHistorySnapshot
  context?: { used: number; size: number; cost?: Cost | null; stale?: boolean }
  tasksStale?: boolean
  freshTaskIds?: string[]
  usage?: AcpUsageLedger
  rateLimits?: RateLimitsSnapshot
  goal?: LodyGoalSnapshot | null
  activity?: LodyActivityMeta
  notice?: LodyNotice
  title?: string | null
  titleSource?: 'explicit' | 'generated' | 'fallback' | 'unset'
  tasks: Record<string, LodyTaskMeta>
  remoteTasks: LodySubagentTask[]
  runs: Record<string, AcpSubagentRun>
  steers: Record<string, 'accepted' | 'applied' | 'failed' | 'unknown'>
}

export type AcpHistorySnapshot = {
  digest: string
  verifiedComplete: boolean
  readAt: number
  entries: Array<{
    id: string
    role: 'user' | 'assistant'
    turnId?: string
    text: string
    blocks: AssistantMessageBlock[]
  }>
}
