import { type TimestampMs, defineRouteContract, type } from '../common'

export type DatabaseSecurityPasswordStorage = 'safeStorage' | 'manual' | 'none'

export type DatabaseSecurityStatus = {
  enabled: boolean
  cipher: 'sqlcipher'
  safeStorageAvailable: boolean
  safeStorageBackend?: string
  passwordStorage: DatabaseSecurityPasswordStorage
  manualUnlockRequired: boolean
  migrationInProgress: boolean
  lastMigrationAt?: TimestampMs
}

export type DatabaseSchemaIssueKind =
  | 'missing_table'
  | 'missing_column'
  | 'missing_index'
  | 'column_type_mismatch'

export type DatabaseSchemaIssue = {
  kind: DatabaseSchemaIssueKind
  table: string
  name: string
  repairable: boolean
  message: string
  expectedType?: string | null
  actualType?: string | null
}

export type DatabaseSchemaDiagnosis = {
  checkedAt: TimestampMs
  isHealthy: boolean
  issues: DatabaseSchemaIssue[]
  repairableIssues: DatabaseSchemaIssue[]
  manualIssues: DatabaseSchemaIssue[]
}

export type DatabaseRepairStatus = 'healthy' | 'repaired' | 'manual-action-required'

export type DatabaseRepairReport = {
  startedAt: TimestampMs
  finishedAt: TimestampMs
  status: DatabaseRepairStatus
  backupPath: string | null
  diagnosisBeforeRepair: DatabaseSchemaDiagnosis
  diagnosisAfterRepair: DatabaseSchemaDiagnosis
  repairedIssues: DatabaseSchemaIssue[]
  remainingIssues: DatabaseSchemaIssue[]
}

export const databaseSecurityGetStatusRoute = defineRouteContract({
  name: 'databaseSecurity.getStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ status: DatabaseSecurityStatus }>()
})

export const databaseSecurityRepairSchemaRoute = defineRouteContract({
  name: 'databaseSecurity.repairSchema',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ report: DatabaseRepairReport }>()
})
