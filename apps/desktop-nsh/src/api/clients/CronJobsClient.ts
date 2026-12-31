import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/cronJobs.routes'
import type {
  CronJob,
  CronJobRun,
  CronJobsSchedulerStatus,
  CronJobsUpsertInput
} from '@shared/contracts/routes/cronJobs.routes'
import { getDeepchatBridge } from './core'

export type { CronJobsUpsertInput }

const toPlainIpcValue = <T>(value: T): T => {
  if (value === null || typeof value !== 'object') {
    return value
  }
  if (value instanceof Date) {
    return new Date(value.getTime()) as T
  }
  if (Array.isArray(value)) {
    return value.map((item) => toPlainIpcValue(item)) as T
  }

  const plain: Record<string, unknown> = {}
  for (const [key, nestedValue] of Object.entries(value as Record<string, unknown>)) {
    plain[key] = toPlainIpcValue(nestedValue)
  }
  return plain as T
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value)

const parseJobResponse = (routeName: string, result: unknown): CronJob => {
  if (!isRecord(result) || !isRecord(result.job) || typeof result.job.id !== 'string') {
    throw new Error(`[CronJobsClient] Invalid job response from ${routeName}`)
  }
  return result.job as unknown as CronJob
}

const parseRunResponse = (routeName: string, result: unknown): CronJobRun => {
  if (!isRecord(result) || !isRecord(result.run) || typeof result.run.id !== 'string') {
    throw new Error(`[CronJobsClient] Invalid run response from ${routeName}`)
  }
  return result.run as unknown as CronJobRun
}

const parseSchedulerStatusResponse = (
  routeName: string,
  result: unknown
): CronJobsSchedulerStatus => {
  if (
    !isRecord(result) ||
    !isRecord(result.schedulerStatus) ||
    typeof result.schedulerStatus.state !== 'string'
  ) {
    throw new Error(`[CronJobsClient] Invalid scheduler status response from ${routeName}`)
  }
  return result.schedulerStatus as unknown as CronJobsSchedulerStatus
}

export function createCronJobsClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function list() {
    const result = await bridge.invoke(routes.cronJobsListRoute.name, {})
    if (!isRecord(result) || !Array.isArray(result.jobs)) {
      throw new Error('[CronJobsClient] Invalid response shape from cronJobs.list')
    }
    return {
      jobs: result.jobs as CronJob[],
      schedulerStatus: parseSchedulerStatusResponse(routes.cronJobsListRoute.name, result)
    }
  }

  async function upsert(input: CronJobsUpsertInput) {
    const result = await bridge.invoke(routes.cronJobsUpsertRoute.name, toPlainIpcValue(input))
    return {
      job: parseJobResponse(routes.cronJobsUpsertRoute.name, result),
      schedulerStatus: parseSchedulerStatusResponse(routes.cronJobsUpsertRoute.name, result)
    }
  }

  async function remove(id: string) {
    const result = await bridge.invoke(routes.cronJobsDeleteRoute.name, { id })
    return parseSchedulerStatusResponse(routes.cronJobsDeleteRoute.name, result)
  }

  async function toggle(id: string, enabled: boolean) {
    const result = await bridge.invoke(routes.cronJobsToggleRoute.name, { id, enabled })
    return {
      job: parseJobResponse(routes.cronJobsToggleRoute.name, result),
      schedulerStatus: parseSchedulerStatusResponse(routes.cronJobsToggleRoute.name, result)
    }
  }

  async function runNow(id: string) {
    const result = await bridge.invoke(routes.cronJobsRunNowRoute.name, { id })
    return {
      job: parseJobResponse(routes.cronJobsRunNowRoute.name, result),
      run: parseRunResponse(routes.cronJobsRunNowRoute.name, result),
      schedulerStatus: parseSchedulerStatusResponse(routes.cronJobsRunNowRoute.name, result)
    }
  }

  async function listRuns(jobId: string, limit?: number) {
    const result = await bridge.invoke(routes.cronJobsListRunsRoute.name, { jobId, limit })
    return result.runs
  }

  async function getRun(runId: string) {
    const result = await bridge.invoke(routes.cronJobsGetRunRoute.name, { runId })
    return parseRunResponse(routes.cronJobsGetRunRoute.name, result)
  }

  async function listDeliveries(runId: string) {
    const result = await bridge.invoke(routes.cronJobsListDeliveriesRoute.name, { runId })
    return result.deliveries
  }

  async function getSchedulerStatus() {
    const result = await bridge.invoke(routes.cronJobsGetSchedulerStatusRoute.name, {})
    return parseSchedulerStatusResponse(routes.cronJobsGetSchedulerStatusRoute.name, result)
  }

  async function reconcileScheduler(reason?: string) {
    const result = await bridge.invoke(routes.cronJobsReconcileSchedulerRoute.name, { reason })
    return parseSchedulerStatusResponse(routes.cronJobsReconcileSchedulerRoute.name, result)
  }

  async function restartScheduler() {
    const result = await bridge.invoke(routes.cronJobsRestartSchedulerRoute.name, {})
    return parseSchedulerStatusResponse(routes.cronJobsRestartSchedulerRoute.name, result)
  }

  async function validateSchedule(input: { cronExpr: string; timezone: string; from?: number }) {
    return await bridge.invoke(routes.cronJobsValidateScheduleRoute.name, input)
  }

  async function previewSchedule(input: {
    cronExpr: string
    timezone: string
    count?: number
    from?: number
  }) {
    return await bridge.invoke(routes.cronJobsPreviewScheduleRoute.name, input)
  }

  return {
    list,
    upsert,
    remove,
    toggle,
    runNow,
    listRuns,
    getRun,
    listDeliveries,
    getSchedulerStatus,
    reconcileScheduler,
    restartScheduler,
    validateSchedule,
    previewSchedule
  }
}

export type CronJobsClient = ReturnType<typeof createCronJobsClient>
