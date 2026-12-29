import type { OrchestrationEffectEvidence, OrchestrationEffectState } from './toolEffect'
import type {
  DeepChatEvaluationRef,
  DeepChatStoredTaskEvaluation,
  DeepChatTaskContract,
  DeepChatTaskContractRef,
  DeepChatTaskEvaluationSummary
} from '../types/task-contract'

export const LIVE_DELEGATION_SCHEMA_VERSION = 1 as const
export const LIVE_DELEGATION_MAX_TITLE_LENGTH = 160
export const LIVE_DELEGATION_MAX_PROMPT_BYTES = 64 * 1024
export const LIVE_DELEGATION_MAX_MESSAGE_BYTES = 8 * 1024
export const LIVE_DELEGATION_MAX_PENDING_MESSAGE_BYTES = 32 * 1024
export const LIVE_DELEGATION_MAX_HANDOFF_BYTES = 16 * 1024
export const LIVE_DELEGATION_HANDOFF_TOKEN_BUDGET = 2_000
export const LIVE_DELEGATION_MAX_RESULT_REF_BYTES = 4 * 1024
export const LIVE_DELEGATION_RESULT_PAGE_DEFAULT_TOKENS = 2_000
export const LIVE_DELEGATION_RESULT_PAGE_MAX_TOKENS = 4_000
export const LIVE_DELEGATION_RESULT_PAGE_MAX_BYTES = 16 * 1024
export const LIVE_DELEGATION_RESULT_CURSOR_MAX_LENGTH = 512
export const LIVE_DELEGATION_MAX_EFFECT_EVIDENCE_BYTES = 8 * 1024
export const LIVE_DELEGATION_MAX_PREVIEW_CHARACTERS = 2 * 1024
export const LIVE_DELEGATION_MAX_EVENT_PREVIEW_CHARACTERS = 16 * 1024
export const LIVE_DELEGATION_MAX_ACTIVE_PER_PARENT = 5
export const LIVE_DELEGATION_MAX_WAITS_PER_PARENT = 5
export const LIVE_DELEGATION_WAIT_DEFAULT_TIMEOUT_MS = 30_000
export const LIVE_DELEGATION_WAIT_MAX_TIMEOUT_MS = 10 * 60_000

export const LIVE_DELEGATION_OPERATIONS = [
  'spawn',
  'send',
  'follow_up',
  'list',
  'inspect',
  'read_result',
  'wait',
  'interrupt'
] as const

export type LiveDelegationOperation = (typeof LIVE_DELEGATION_OPERATIONS)[number]

export type LiveDelegationStatus =
  | 'queued'
  | 'running'
  | 'waiting_permission'
  | 'waiting_question'
  | 'idle'
  | 'failed'
  | 'interrupted'

export type LiveDelegationTurnStatus =
  | 'queued'
  | 'running'
  | 'waiting_permission'
  | 'waiting_question'
  | 'completed'
  | 'failed'
  | 'cancelled'
  | 'interrupted'

export type LiveDelegationEventDirection = 'parent_to_child' | 'child_to_parent'

export type LiveDelegationEventKind =
  'message' | 'turn_completed' | 'turn_failed' | 'turn_cancelled' | 'turn_interrupted'

export interface LiveDelegationSubagentContext {
  delegationId: string
}

export interface LiveDelegationTapeReceipt {
  linkEntry: {
    sessionId: string
    entryId: number
  }
  childSessionId: string
  childHeadEntryId: number
  childEntryCount: number
  outcome: 'completed' | 'error' | 'cancelled'
}

export interface LiveDelegationResultRef {
  schemaVersion: 1
  childSessionId: string
  childMessageId: string
  answerSha256: string
  answerBytes: number
  answerEstimatedTokens: number
  handoffSource: 'handoff_section' | 'result_section' | 'final_answer'
  handoffTruncated: boolean
}

export interface LiveDelegation {
  schemaVersion: typeof LIVE_DELEGATION_SCHEMA_VERSION
  id: string
  parentSessionId: string
  childSessionId: string | null
  slotId: string
  targetAgentId: string
  title: string
  status: LiveDelegationStatus
  lastTurnSeq: number
  lastSummary: string | null
  lastError: string | null
  createdAt: number
  updatedAt: number
  revision: number
}

export interface LiveDelegationTurn {
  id: string
  delegationId: string
  seq: number
  kind: 'initial' | 'follow_up'
  prompt: string
  status: LiveDelegationTurnStatus
  resultSummary: string | null
  error: string | null
  resultRef: LiveDelegationResultRef | null
  tapeReceipt: LiveDelegationTapeReceipt | null
  taskContract: DeepChatTaskContract | null
  taskContractRef: DeepChatTaskContractRef | null
  inheritedTaskContractRef: DeepChatTaskContractRef | null
  evaluation: DeepChatStoredTaskEvaluation | null
  evaluationRef: DeepChatEvaluationRef | null
  effectState: OrchestrationEffectState
  effectEvidence: OrchestrationEffectEvidence | null
  createdAt: number
  startedAt: number | null
  updatedAt: number
  completedAt: number | null
}

export interface LiveDelegationEvent {
  id: number
  delegationId: string
  parentSessionId: string
  direction: LiveDelegationEventDirection
  kind: LiveDelegationEventKind
  content: string
  relatedTurnId: string | null
  consumedByTurnId: string | null
  evaluation: DeepChatStoredTaskEvaluation | null
  evaluationRef: DeepChatEvaluationRef | null
  createdAt: number
}

export interface LiveDelegationSummary extends Omit<LiveDelegation, 'lastSummary' | 'lastError'> {
  summaryPreview: string | null
  errorPreview: string | null
}

export interface LiveDelegationTurnSummary
  extends Omit<
    LiveDelegationTurn,
    | 'prompt'
    | 'resultSummary'
    | 'error'
    | 'taskContract'
    | 'taskContractRef'
    | 'inheritedTaskContractRef'
    | 'evaluation'
    | 'evaluationRef'
  > {
  promptPreview: string
  resultPreview: string | null
  errorPreview: string | null
  evaluation: DeepChatTaskEvaluationSummary | null
}

export interface LiveDelegationEventSummary
  extends Omit<LiveDelegationEvent, 'content' | 'evaluation' | 'evaluationRef'> {
  contentPreview: string
  contentTruncated: boolean
  evaluation: DeepChatTaskEvaluationSummary | null
}

export interface LiveDelegationResultPage {
  schemaVersion: 1
  delegationId: string
  turnId: string
  turnSeq: number
  childSessionId: string
  childMessageId: string
  answerSha256: string
  answerBytes: number
  answerEstimatedTokens: number
  evaluation: DeepChatTaskEvaluationSummary | null
  text: string
  nextCursor: string | null
  done: boolean
}

export interface LiveDelegationDetail {
  delegation: LiveDelegationSummary
  turns: LiveDelegationTurnSummary[]
}

export function parseLiveDelegationSubagentContext(
  value: unknown
): LiveDelegationSubagentContext | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined
  const record = value as Record<string, unknown>
  const keys = Object.keys(record)
  if (keys.length !== 1 || typeof record.delegationId !== 'string') return undefined
  const delegationId = record.delegationId.trim()
  if (delegationId.length < 1 || delegationId.length > 256) return undefined
  return { delegationId }
}
