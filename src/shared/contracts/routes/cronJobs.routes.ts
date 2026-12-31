import { defineRouteContract, type } from '../common'
import {
  CRON_JOB_CONCURRENCY_POLICIES,
  CRON_JOB_DELIVERY_STATUSES,
  CRON_JOB_DELIVERY_TARGET_TYPES,
  CRON_JOB_MISFIRE_POLICIES,
  CRON_JOB_MODEL_POLICIES,
  CRON_JOB_OUTPUT_MODES,
  CRON_JOB_RUNTIME_POLICIES,
  CRON_JOB_RUN_REASONS,
  CRON_JOB_RUN_STATUSES,
  CRON_JOB_SESSION_MODES,
  CRON_JOB_STATUSES,
  CRON_JOBS_SCHEDULER_STATES
} from '../../cronJobs'

export type CronJobRunStatus = (typeof CRON_JOB_RUN_STATUSES)[number]

export type CronJobRunReason = (typeof CRON_JOB_RUN_REASONS)[number]

export type CronJobMisfirePolicy = (typeof CRON_JOB_MISFIRE_POLICIES)[number]

export type CronJobStatus = (typeof CRON_JOB_STATUSES)[number]

export type CronJobOutputMode = (typeof CRON_JOB_OUTPUT_MODES)[number]

export type CronJobModelPolicy = (typeof CRON_JOB_MODEL_POLICIES)[number]

export type CronJobRuntimePolicy = (typeof CRON_JOB_RUNTIME_POLICIES)[number]

export type CronJobConcurrencyPolicy = (typeof CRON_JOB_CONCURRENCY_POLICIES)[number]

export type CronJobSessionMode = (typeof CRON_JOB_SESSION_MODES)[number]

export type CronJobDeliveryTargetType = (typeof CRON_JOB_DELIVERY_TARGET_TYPES)[number]

export type CronJobDeliveryStatus = (typeof CRON_JOB_DELIVERY_STATUSES)[number]

export type CronJobsSchedulerState = (typeof CRON_JOBS_SCHEDULER_STATES)[number]

export type CronJobRuntime = {
  maxDurationMs: number
  maxTurns: number
  concurrencyPolicy: CronJobConcurrencyPolicy
}

export type CronJobAgentSnapshot = {
  version: 1
  capturedAt: number
  agent: {
    id: string
    name: string
    type: 'deepchat' | 'acp'
  }
  config: unknown | null
}

export type CronJobDeliveryTarget = {
  type: 'remote'
  remoteId: string
  channelId: string
  mode: 'summary' | 'full'
}

export type CronJobDelivery = {
  targets: CronJobDeliveryTarget[]
  suppressSuccessNotification: boolean
  notifyOnFailure: boolean
}

export type CronJob = {
  id: string
  name: string
  description: string | null
  enabled: boolean
  status: CronJobStatus
  cronExpr: string
  timezone: string
  agentId: string | null
  nextRunAt: number | null
  misfirePolicy: CronJobMisfirePolicy
  maxCatchUpRuns: number | null
  scheduleError: string | null
  taskPrompt: string
  taskSystemInstruction: string | null
  taskOutputMode: CronJobOutputMode
  modelPolicy: CronJobModelPolicy
  toolPolicy: CronJobRuntimePolicy
  permissionPolicy: CronJobRuntimePolicy
  sessionMode: CronJobSessionMode
  reuseSessionId: string | null
  runtime: CronJobRuntime
  agentSnapshot: CronJobAgentSnapshot | null
  delivery: CronJobDelivery
  createdAt: number
  updatedAt: number
}

export type CronJobRun = {
  id: string
  jobId: string
  sessionId: string | null
  scheduledAt: number
  queuedAt: number
  startedAt: number | null
  completedAt: number | null
  status: CronJobRunStatus
  reason: CronJobRunReason
  outputMessageId: string | null
  outputPreview: string | null
  error: string | null
  claimedAt: number | null
  claimOwner: string | null
  createdAt: number
  updatedAt: number
}

export type CronJobDeliveryReceipt = {
  id: string
  jobId: string
  runId: string
  targetType: CronJobDeliveryTargetType
  target: CronJobDeliveryTarget
  status: CronJobDeliveryStatus
  remoteMessageId: string | null
  error: string | null
  createdAt: number
  updatedAt: number
}

export type CronJobsSchedulerStatus = {
  state: CronJobsSchedulerState
  pid: number | null
  enabledJobCount: number
  nextRunAt: number | null
  lastHeartbeatAt: number | null
  lastError: string | null
  restartAttempts: number
  updatedAt: number
}

export const cronJobsListRoute = defineRouteContract({
  name: 'cronJobs.list',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ jobs: CronJob[]; schedulerStatus: CronJobsSchedulerStatus }>()
})

export type CronJobsUpsertInput = {
  name: string
  enabled: boolean
  cronExpr: string
  timezone: string
  agentId: string | null
  id?: string
  description?: string | null
  status?: CronJobStatus
  nextRunAt?: number | null
  misfirePolicy?: CronJobMisfirePolicy
  maxCatchUpRuns?: number | null
  scheduleError?: string | null
  taskPrompt?: string
  taskSystemInstruction?: string | null
  taskOutputMode?: CronJobOutputMode
  modelPolicy?: CronJobModelPolicy
  toolPolicy?: CronJobRuntimePolicy
  permissionPolicy?: CronJobRuntimePolicy
  sessionMode?: CronJobSessionMode
  reuseSessionId?: string | null
  runtime?: CronJobRuntime
  agentSnapshot?: CronJobAgentSnapshot | null
  delivery?: CronJobDelivery
}

export const cronJobsUpsertRoute = defineRouteContract({
  name: 'cronJobs.upsert',
  input: type<CronJobsUpsertInput>(),
  output: type<{ job: CronJob; schedulerStatus: CronJobsSchedulerStatus }>()
})

export const cronJobsDeleteRoute = defineRouteContract({
  name: 'cronJobs.delete',
  input: type<{ id: string }>(),
  output: type<{ schedulerStatus: CronJobsSchedulerStatus }>()
})

export const cronJobsToggleRoute = defineRouteContract({
  name: 'cronJobs.toggle',
  input: type<{ id: string; enabled: boolean }>(),
  output: type<{ job: CronJob; schedulerStatus: CronJobsSchedulerStatus }>()
})

export const cronJobsRunNowRoute = defineRouteContract({
  name: 'cronJobs.runNow',
  input: type<{ id: string }>(),
  output: type<{
    job: CronJob
    run: CronJobRun
    schedulerStatus: CronJobsSchedulerStatus
  }>()
})

export const cronJobsListRunsRoute = defineRouteContract({
  name: 'cronJobs.listRuns',
  input: type<{ jobId: string; limit?: number }>(),
  output: type<{ runs: CronJobRun[] }>()
})

export const cronJobsGetRunRoute = defineRouteContract({
  name: 'cronJobs.getRun',
  input: type<{ runId: string }>(),
  output: type<{ run: CronJobRun }>()
})

export const cronJobsListDeliveriesRoute = defineRouteContract({
  name: 'cronJobs.listDeliveries',
  input: type<{ runId: string }>(),
  output: type<{ deliveries: CronJobDeliveryReceipt[] }>()
})

export const cronJobsGetSchedulerStatusRoute = defineRouteContract({
  name: 'cronJobs.getSchedulerStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ schedulerStatus: CronJobsSchedulerStatus }>()
})

export const cronJobsReconcileSchedulerRoute = defineRouteContract({
  name: 'cronJobs.reconcileScheduler',
  acceptsEmptyInput: true,
  input: type<{ reason?: string }>(),
  output: type<{ schedulerStatus: CronJobsSchedulerStatus }>()
})

export const cronJobsRestartSchedulerRoute = defineRouteContract({
  name: 'cronJobs.restartScheduler',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ schedulerStatus: CronJobsSchedulerStatus }>()
})

export const cronJobsValidateScheduleRoute = defineRouteContract({
  name: 'cronJobs.validateSchedule',
  input: type<{
    cronExpr: string
    timezone: string
    from?: number
  }>(),
  output: type<{
    valid: boolean
    error: string | null
    nextRunAt: number | null
  }>()
})

export const cronJobsPreviewScheduleRoute = defineRouteContract({
  name: 'cronJobs.previewSchedule',
  input: type<{
    cronExpr: string
    timezone: string
    count?: number
    from?: number
  }>(),
  output: type<{ runs: number[]; error: string | null }>()
})
