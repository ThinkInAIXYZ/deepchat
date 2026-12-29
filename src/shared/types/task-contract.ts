export const DEEPCHAT_TASK_CONTRACT_SCHEMA_VERSION = 1 as const
export const DEEPCHAT_TASK_CONTRACT_HASH_VERSION = 1 as const
export const DEEPCHAT_TASK_CONTRACT_REF_SCHEMA_VERSION = 1 as const
export const DEEPCHAT_LEGACY_TASK_EVALUATION_SCHEMA_VERSION = 1 as const
export const DEEPCHAT_LEGACY_TASK_EVALUATOR_VERSION = 'task-contract-v1' as const
export const DEEPCHAT_TASK_EVALUATION_SCHEMA_VERSION = 2 as const
export const DEEPCHAT_TASK_EVALUATION_HASH_VERSION = 1 as const
export const DEEPCHAT_TASK_EVALUATOR_VERSION = 'handoff-format-v1' as const
export const DEEPCHAT_EVALUATION_REF_SCHEMA_VERSION = 1 as const

export const MAX_TASK_CONTRACT_BYTES = 128 * 1024
export const MAX_TASK_CONTRACT_REQUIREMENTS = 64
export const MAX_TASK_CONTRACT_REF_BYTES = 4 * 1024
export const MAX_TASK_EVALUATION_BYTES = 32 * 1024
export const MAX_TASK_EVALUATION_REF_BYTES = 4 * 1024
export const MAX_TASK_EVALUATION_RECORDS = 64
export const MAX_TASK_EVALUATION_PARENT_EVIDENCE = 16
export const MAX_TASK_EVALUATION_CANDIDATE_BYTES = 1024 * 1024

export const DEEPCHAT_TASK_EVALUATION_REASON_CODES = [
  'candidate_missing',
  'candidate_too_large',
  'execution_cancelled',
  'execution_interrupted',
  'required_sections_present',
  'required_sections_missing'
] as const

export const DEEPCHAT_LEGACY_TASK_EVALUATION_REASON_CODES = [
  'candidate_missing',
  'candidate_too_large',
  'candidate_too_complex',
  'execution_cancelled',
  'execution_interrupted',
  'required_sections_present',
  'required_sections_missing',
  'result_schema_valid',
  'result_section_missing',
  'result_json_invalid',
  'result_schema_mismatch',
  'evaluator_error'
] as const

export type DeepChatTaskEvaluationReasonCode =
  (typeof DEEPCHAT_TASK_EVALUATION_REASON_CODES)[number]
export type DeepChatTaskEvaluationFormatStatus = 'valid' | 'invalid' | 'indeterminate'
export type DeepChatTaskEvaluationExecutionStatus =
  | 'completed'
  | 'failed'
  | 'cancelled'
  | 'interrupted'
export type DeepChatTaskEvaluationOutcome = 'valid' | 'invalid' | 'indeterminate'
export type DeepChatLegacyTaskEvaluationReasonCode =
  (typeof DEEPCHAT_LEGACY_TASK_EVALUATION_REASON_CODES)[number]
export type DeepChatLegacyTaskEvaluationOutcome = 'passed' | 'failed' | 'indeterminate'

export interface DeepChatTaskContractRef {
  readonly schemaVersion: typeof DEEPCHAT_TASK_CONTRACT_REF_SCHEMA_VERSION
  readonly sessionId: string
  readonly tapeIdentity: string
  readonly entryId: number
  readonly contractHash: string
}

export interface DeepChatEvaluationRef {
  readonly schemaVersion: typeof DEEPCHAT_EVALUATION_REF_SCHEMA_VERSION
  readonly sessionId: string
  readonly tapeIdentity: string
  readonly entryId: number
  readonly evaluationHash: string
}

export type DeepChatTaskEvaluationCandidate =
  | {
      readonly kind: 'answer'
      readonly sha256: string
      readonly utf8Bytes: number
    }
  | {
      readonly kind: 'absent'
    }

export interface DeepChatTaskEvaluationRecord {
  readonly requirementId: string | null
  readonly requirementKind: 'required_sections' | null
  readonly outcome: DeepChatTaskEvaluationOutcome
  readonly code: DeepChatTaskEvaluationReasonCode
  readonly section: string | null
  readonly additionalEvidenceCount: number
}

export interface DeepChatTaskEvaluation {
  readonly schemaVersion: typeof DEEPCHAT_TASK_EVALUATION_SCHEMA_VERSION
  readonly hashVersion: typeof DEEPCHAT_TASK_EVALUATION_HASH_VERSION
  readonly evaluatorVersion: typeof DEEPCHAT_TASK_EVALUATOR_VERSION
  readonly evaluationKind: 'handoff_format'
  readonly turnId: string
  readonly taskContractHash: string
  readonly candidate: DeepChatTaskEvaluationCandidate
  readonly executionStatus: DeepChatTaskEvaluationExecutionStatus
  readonly formatStatus: DeepChatTaskEvaluationFormatStatus
  readonly reasonCodes: readonly DeepChatTaskEvaluationReasonCode[]
  readonly records: readonly DeepChatTaskEvaluationRecord[]
  readonly omittedRecordCount: number
  readonly evaluationHash: string
}

export interface DeepChatLegacyTaskEvaluationRecord {
  readonly requirementId: string | null
  readonly requirementKind: 'required_sections' | 'result_schema' | null
  readonly outcome: DeepChatLegacyTaskEvaluationOutcome
  readonly code: DeepChatLegacyTaskEvaluationReasonCode
  readonly section: string | null
  readonly instancePath: string | null
  readonly keyword: string | null
  readonly additionalEvidenceCount: number
}

export interface DeepChatLegacyTaskEvaluation {
  readonly schemaVersion: typeof DEEPCHAT_LEGACY_TASK_EVALUATION_SCHEMA_VERSION
  readonly hashVersion: typeof DEEPCHAT_TASK_EVALUATION_HASH_VERSION
  readonly evaluatorVersion: typeof DEEPCHAT_LEGACY_TASK_EVALUATOR_VERSION
  readonly turnId: string
  readonly taskContractHash: string
  readonly candidate: DeepChatTaskEvaluationCandidate
  readonly executionStatus: DeepChatTaskEvaluationExecutionStatus
  readonly verdict: DeepChatLegacyTaskEvaluationOutcome
  readonly disposition: 'accepted' | 'parked'
  readonly reasonCodes: readonly DeepChatLegacyTaskEvaluationReasonCode[]
  readonly records: readonly DeepChatLegacyTaskEvaluationRecord[]
  readonly omittedRecordCount: number
  readonly evaluationHash: string
}

export type DeepChatStoredTaskEvaluation = DeepChatTaskEvaluation | DeepChatLegacyTaskEvaluation

export interface DeepChatTaskEvaluationSummary {
  readonly evaluationKind: 'handoff_format'
  readonly formatStatus: DeepChatTaskEvaluationFormatStatus
  readonly reasonCodes: readonly DeepChatTaskEvaluationReasonCode[]
  readonly candidate: DeepChatTaskEvaluationCandidate
  readonly evidence: readonly DeepChatTaskEvaluationRecord[]
  readonly evaluationRef: DeepChatEvaluationRef
  readonly omittedEvidenceCount: number
}

export interface DeepChatTaskSchema {
  readonly input: {
    readonly kind: 'text'
    readonly maxBytes: number
  }
  readonly output: {
    readonly kind: 'markdown'
  }
}

export interface DeepChatTaskConfig {
  readonly completionMode: 'single_response'
  readonly retryMode: 'parent_follow_up'
  readonly creationReason: 'delegation_created' | 'legacy_recovery'
  readonly predecessorEvaluationRef: DeepChatEvaluationRef | null
}

export interface DeepChatTaskDescription {
  readonly delegationId: string
  readonly turnId: string
  readonly turnSeq: number
  readonly turnKind: 'initial' | 'follow_up'
  readonly parentSessionId: string
  readonly slotId: string
  readonly targetAgentId: string
  readonly title: string
  readonly prompt: string
}

export type DeepChatTaskWorkspaceCeiling =
  | { readonly kind: 'path'; readonly path: string }
  | { readonly kind: 'runtime_default' }

export interface DeepChatRequiredSectionsHandoffFormat {
  readonly id: string
  readonly kind: 'required_sections'
  readonly level: 2
  readonly sections: readonly string[]
}

export type DeepChatHandoffFormatRequirement = DeepChatRequiredSectionsHandoffFormat

export interface DeepChatTaskHarness {
  readonly acceptance: readonly DeepChatHandoffFormatRequirement[]
  readonly ceilings: {
    readonly maxToolEffect: 'read' | 'write'
    readonly workspace: DeepChatTaskWorkspaceCeiling
    readonly maxSubagentDepth: number
  }
}

export interface DeepChatTaskContract {
  readonly schemaVersion: typeof DEEPCHAT_TASK_CONTRACT_SCHEMA_VERSION
  readonly hashVersion: typeof DEEPCHAT_TASK_CONTRACT_HASH_VERSION
  readonly taskSchema: DeepChatTaskSchema
  readonly taskConfig: DeepChatTaskConfig
  readonly taskDescription: DeepChatTaskDescription
  readonly taskHarness: DeepChatTaskHarness
  readonly contractHash: string
}

export interface DeepChatTaskContractContext {
  readonly contract: DeepChatTaskContract
  readonly localRef: DeepChatTaskContractRef
}
