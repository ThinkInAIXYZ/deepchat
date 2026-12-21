import type { PowerEventsPort } from '@/host/ports'
import { getHostPorts } from '@/host/runtime'
import {
  CRON_JOBS_DEFAULT_DELIVERY as DEFAULT_DELIVERY,
  CRON_JOBS_DEFAULT_RUNTIME as DEFAULT_RUNTIME,
  CRON_JOBS_DEFAULT_SESSION_MODE as DEFAULT_SESSION_MODE,
  type CronJob,
  type CronJobAgentSnapshot,
  type CronJobDeliveryReceipt,
  type CronJobRun,
  type CronJobsSchedulerStatus,
  type CronJobStatus,
  type CronSchedulePreview,
  type CronScheduleValidation
} from '@shared/cronJobs'
import type { cronJobsUpsertInputSchema } from '@shared/contracts/routes/cronJobs.routes'
import type { AgentSettingsPort } from '@/agent/settings'
import type { z } from 'zod'
import type { SchedulerDatabase } from './data/database'
import type { SessionRuntimeEventPort } from '@/session/runtimeEvents'
import { CronExpressionService } from './cronExpressionService'
import { CronJobDeliveryRouter, type CronJobRemoteDeliveryPort } from './deliveryRouter'
import { CronJobsRepository } from './repository'
import { CronJobRunExecutor, type CronJobRunSessionStarter } from './runExecutor'
import { validateReusedSessionForAgent, type CronJobSessionLookupPort } from './runSessionStarter'
import { CronJobRuntimeResolver } from './runtimeResolver'
import {
  SchedulerProcessManager,
  type SchedulerProcessManagerDeps,
  type SchedulerRunDueEvent
} from './schedulerProcessManager'

export type CronJobsUpsertInput = z.input<typeof cronJobsUpsertInputSchema>
type CronJobDraft = Omit<CronJob, 'id' | 'createdAt' | 'updatedAt' | 'reuseSessionId'> & {
  id?: string
  reuseSessionId?: string | null
}

export interface SchedulerServiceDeps {
  database: SchedulerDatabase
  runSessionStarter: CronJobRunSessionStarter
  remoteDeliveryPort: CronJobRemoteDeliveryPort
  sessionEvents: SessionRuntimeEventPort
  agentSettings: Pick<AgentSettingsPort, 'listAgents' | 'resolveDeepChatAgentConfig'>
  sessions?: CronJobSessionLookupPort
  schedulerManager?: SchedulerProcessManager
  scheduleService?: CronExpressionService
  runtimeResolver?: CronJobRuntimeResolver
  deliveryRouter?: CronJobDeliveryRouter
  createSchedulerManager?: (
    deps: Omit<SchedulerProcessManagerDeps, 'spawnHost'>
  ) => SchedulerProcessManager
  powerMonitor?: Pick<PowerEventsPort, 'on' | 'off'>
}

// Toggling or reconciling a job must not re-pin it to the agent's current settings:
// keep the snapshot it already has and capture one only when it has none.
function keepStoredSnapshot(
  job: Pick<CronJob, 'agentSnapshot'>,
  captured: CronJobAgentSnapshot | null
): CronJobAgentSnapshot | null {
  return captured === null ? null : (job.agentSnapshot ?? captured)
}

export class SchedulerService {
  private readonly repository: CronJobsRepository
  private readonly schedulerManager: SchedulerProcessManager
  private readonly scheduleService: CronExpressionService
  private readonly deliveryRouter: CronJobDeliveryRouter
  private readonly runtimeResolver: CronJobRuntimeResolver
  private readonly runExecutor: CronJobRunExecutor
  private readonly sessions?: CronJobSessionLookupPort
  private started = false
  private drainingQueuedRuns = false
  private pendingQueuedDrain = false
  private powerMonitor: Pick<PowerEventsPort, 'on' | 'off'> | null = null
  private readonly resumeHandler = () => {
    void this.reconcileScheduler('system-resume')
  }

  constructor(deps: SchedulerServiceDeps) {
    this.sessions = deps.sessions
    this.repository = new CronJobsRepository(deps.database)
    this.scheduleService = deps.scheduleService ?? new CronExpressionService()
    this.runtimeResolver = deps.runtimeResolver ?? new CronJobRuntimeResolver(deps.agentSettings)
    this.deliveryRouter =
      deps.deliveryRouter ?? new CronJobDeliveryRouter(this.repository, deps.remoteDeliveryPort)
    this.runExecutor = new CronJobRunExecutor(
      this.repository,
      deps.runSessionStarter,
      this.deliveryRouter,
      deps.sessionEvents,
      () => {
        void this.drainQueuedRuns().catch((error) => {
          console.error('[CronJobs] Failed to drain queued runs:', error)
        })
      }
    )
    const managerDeps: Omit<SchedulerProcessManagerDeps, 'spawnHost'> = {
      dbPath: deps.database.getDatabasePath(),
      dbPassword: deps.database.getDatabasePassword(),
      getSnapshot: () => this.repository.getSchedulerSnapshot(),
      onRunDue: async (event) => {
        await this.processDueRun(event)
      }
    }
    this.schedulerManager =
      deps.schedulerManager ??
      deps.createSchedulerManager?.(managerDeps) ??
      new SchedulerProcessManager(managerDeps)
    this.powerMonitor = deps.powerMonitor ?? null
  }

  start(): void {
    if (this.started) {
      return
    }
    this.started = true
    this.failStaleRunningRuns()
    void this.drainQueuedRuns().catch((error) => {
      console.error('[CronJobs] Failed to drain queued runs on startup:', error)
    })
    void this.attachPowerMonitor()
    void this.reconcileScheduler('startup')
  }

  notifySessionIdle(sessionId: string): void {
    this.runExecutor.notifySessionIdle(sessionId)
  }

  async stop(): Promise<void> {
    this.started = false
    if (this.powerMonitor) {
      this.powerMonitor.off('resume', this.resumeHandler)
      this.powerMonitor = null
    }
    await this.schedulerManager.stop('app-quit')
  }

  async destroy(): Promise<void> {
    await this.stop()
    this.runExecutor.dispose()
  }

  async list(): Promise<{
    jobs: CronJob[]
    schedulerStatus: CronJobsSchedulerStatus
  }> {
    await this.reconcileScheduler('list')
    return {
      jobs: this.repository.listJobs(),
      schedulerStatus: this.schedulerManager.getStatus()
    }
  }

  async upsert(
    input: CronJobsUpsertInput,
    beforeMutation?: () => void
  ): Promise<{
    job: CronJob
    schedulerStatus: CronJobsSchedulerStatus
  }> {
    const existing = input.id ? this.repository.getJob(input.id) : null
    const draft = this.buildJobDraft(input, existing)
    this.validateReuseSessionSelection(draft, existing)
    const jobState = await this.computeJobState(draft, Date.now(), true)
    beforeMutation?.()
    const job = this.repository.upsertJob({
      ...draft,
      enabled: jobState.enabled,
      status: jobState.status,
      nextRunAt: jobState.nextRunAt,
      scheduleError: jobState.scheduleError,
      agentSnapshot: jobState.agentSnapshot
    })
    const schedulerStatus = await this.reconcileScheduler('job-upsert')
    return { job, schedulerStatus }
  }

  async delete(id: string, beforeMutation?: () => void): Promise<CronJobsSchedulerStatus> {
    this.repository.requireJob(id)
    beforeMutation?.()
    this.repository.deleteJob(id)
    return await this.reconcileScheduler('job-delete')
  }

  async toggle(
    id: string,
    enabled: boolean,
    beforeMutation?: () => void
  ): Promise<{
    job: CronJob
    schedulerStatus: CronJobsSchedulerStatus
  }> {
    const existing = this.repository.requireJob(id)
    const draft = this.buildJobDraft({
      ...existing,
      enabled
    })
    const jobState = await this.computeJobState(draft, Date.now(), true)
    beforeMutation?.()
    const job = this.repository.updateJobComputedState(id, {
      enabled: jobState.enabled,
      status: jobState.status,
      nextRunAt: jobState.nextRunAt,
      scheduleError: jobState.scheduleError,
      agentSnapshot: keepStoredSnapshot(existing, jobState.agentSnapshot)
    })
    const schedulerStatus = await this.reconcileScheduler('job-toggle')
    return { job, schedulerStatus }
  }

  async runNow(
    id: string,
    beforeMutation?: () => void
  ): Promise<{
    job: CronJob
    run: CronJobRun
    schedulerStatus: CronJobsSchedulerStatus
  }> {
    const job = this.repository.requireJob(id)
    await this.assertRunnable(job)
    beforeMutation?.()
    const run = this.repository.queueRun({
      jobId: id,
      scheduledAt: Date.now(),
      reason: 'manual'
    })
    await this.processDueRun({
      jobId: id,
      runId: run.id,
      scheduledAt: run.scheduledAt,
      reason: run.reason
    })
    const completed = this.repository.getRun(run.id) ?? run
    const latestJob = this.repository.getJob(id) ?? job
    const schedulerStatus = await this.reconcileScheduler('manual-run')
    return { job: latestJob, run: completed, schedulerStatus }
  }

  listRuns(jobId: string, limit?: number): CronJobRun[] {
    this.repository.requireJob(jobId)
    return this.repository.listRunsByJob(jobId, limit)
  }

  getRun(id: string): CronJobRun {
    return this.repository.requireRun(id)
  }

  listDeliveries(runId: string): CronJobDeliveryReceipt[] {
    this.repository.requireRun(runId)
    return this.repository.listDeliveriesByRun(runId)
  }

  getSchedulerStatus(): CronJobsSchedulerStatus {
    return this.schedulerManager.getStatus()
  }

  async reconcileScheduler(reason = 'manual'): Promise<CronJobsSchedulerStatus> {
    await this.reconcileStoredSchedules(Date.now())
    return await this.schedulerManager.reconcile(reason)
  }

  async restartScheduler(): Promise<CronJobsSchedulerStatus> {
    return await this.schedulerManager.restart()
  }

  validateSchedule(input: {
    cronExpr: string
    timezone: string
    from?: number
  }): CronScheduleValidation {
    return this.scheduleService.validate(input.cronExpr, input.timezone, input.from)
  }

  previewSchedule(input: {
    cronExpr: string
    timezone: string
    count?: number
    from?: number
  }): CronSchedulePreview {
    return this.scheduleService.preview(input.cronExpr, input.timezone, input.count, input.from)
  }

  private async attachPowerMonitor(): Promise<void> {
    if (this.powerMonitor) {
      this.powerMonitor.off('resume', this.resumeHandler)
      this.powerMonitor.on('resume', this.resumeHandler)
      return
    }

    try {
      const powerMonitor = getHostPorts().power
      this.powerMonitor = powerMonitor
      powerMonitor.off('resume', this.resumeHandler)
      powerMonitor.on('resume', this.resumeHandler)
    } catch (error) {
      console.warn('[CronJobs] Failed to attach power monitor resume handler:', error)
    }
  }

  private failStaleRunningRuns(): void {
    const failedCount = this.repository.markRunningRunsFailed(
      'Cron job runner stopped before completion.'
    )
    if (failedCount > 0) {
      console.warn('[CronJobs] Marked stale running runs as failed:', { failedCount })
    }
  }

  private buildJobDraft(input: CronJobsUpsertInput, existing?: CronJob | null): CronJobDraft {
    const stored =
      existing === undefined ? (input.id ? this.repository.getJob(input.id) : null) : existing
    const sessionMode = input.sessionMode ?? stored?.sessionMode ?? DEFAULT_SESSION_MODE
    const reuseSessionId =
      sessionMode === 'reuse_session'
        ? input.reuseSessionId === undefined
          ? stored && input.agentId === stored.agentId
            ? undefined
            : null
          : input.reuseSessionId
        : null
    return {
      id: input.id,
      name: input.name,
      description: input.description ?? stored?.description ?? null,
      enabled: input.enabled,
      status: input.status ?? stored?.status ?? (input.enabled ? 'ready' : 'disabled'),
      cronExpr: input.cronExpr,
      timezone: input.timezone,
      agentId: input.agentId,
      nextRunAt: input.nextRunAt ?? stored?.nextRunAt ?? null,
      misfirePolicy: input.misfirePolicy ?? stored?.misfirePolicy ?? 'skip',
      maxCatchUpRuns: input.maxCatchUpRuns ?? stored?.maxCatchUpRuns ?? null,
      scheduleError: input.scheduleError ?? stored?.scheduleError ?? null,
      taskPrompt: input.taskPrompt ?? stored?.taskPrompt ?? '',
      taskSystemInstruction: input.taskSystemInstruction ?? stored?.taskSystemInstruction ?? null,
      taskOutputMode: input.taskOutputMode ?? stored?.taskOutputMode ?? 'final_message',
      modelPolicy: input.modelPolicy ?? stored?.modelPolicy ?? 'follow_agent',
      toolPolicy: input.toolPolicy ?? stored?.toolPolicy ?? 'follow_agent',
      permissionPolicy: input.permissionPolicy ?? stored?.permissionPolicy ?? 'follow_agent',
      sessionMode,
      reuseSessionId,
      runtime: input.runtime ?? stored?.runtime ?? { ...DEFAULT_RUNTIME },
      agentSnapshot: input.agentSnapshot ?? stored?.agentSnapshot ?? null,
      delivery:
        input.delivery ??
        stored?.delivery ??
        ({
          ...DEFAULT_DELIVERY,
          targets: [...DEFAULT_DELIVERY.targets]
        } as CronJobDraft['delivery'])
    }
  }

  private validateReuseSessionSelection(draft: CronJobDraft, existing: CronJob | null): void {
    if (draft.sessionMode !== 'reuse_session' || !draft.reuseSessionId) {
      return
    }
    const selectionChanged =
      !existing ||
      draft.reuseSessionId !== existing.reuseSessionId ||
      draft.agentId !== existing.agentId ||
      draft.sessionMode !== existing.sessionMode
    if (!selectionChanged) {
      return
    }
    if (!draft.agentId) {
      throw new Error('Cron job requires an enabled agent before selecting a session to reuse.')
    }
    if (!this.sessions) {
      return
    }
    validateReusedSessionForAgent(
      this.sessions.get(draft.reuseSessionId),
      draft.reuseSessionId,
      draft.agentId
    )
  }

  private async computeJobState(
    input: Pick<
      CronJob,
      | 'enabled'
      | 'cronExpr'
      | 'timezone'
      | 'agentId'
      | 'taskPrompt'
      | 'modelPolicy'
      | 'toolPolicy'
      | 'permissionPolicy'
      | 'agentSnapshot'
    >,
    now: number,
    throwOnInvalid: boolean
  ): Promise<{
    enabled: boolean
    status: CronJobStatus
    nextRunAt: number | null
    scheduleError: string | null
    agentSnapshot: CronJobAgentSnapshot | null
  }> {
    const validation = this.scheduleService.validate(input.cronExpr, input.timezone, now)
    let status = await this.resolveAgentStatus(input)
    let enabled = input.enabled
    const taskPrompt = input.taskPrompt.trim()

    if (!enabled && status === 'ready') {
      status = 'disabled'
    }

    if (enabled && !taskPrompt) {
      if (throwOnInvalid) {
        throw new Error('Cron job task prompt is required.')
      }
      enabled = false
      status = 'disabled'
    }

    if (enabled && status !== 'ready') {
      if (throwOnInvalid) {
        throw new Error('Cron job requires an enabled agent.')
      }
      enabled = false
    }

    if (!validation.valid && enabled) {
      if (throwOnInvalid) {
        throw new Error(validation.error ?? 'Invalid cron schedule.')
      }
      enabled = false
    }

    return {
      enabled,
      status,
      nextRunAt: enabled && status === 'ready' ? validation.nextRunAt : null,
      scheduleError: validation.error,
      agentSnapshot: await this.captureSnapshotIfNeeded(input)
    }
  }

  private async resolveAgentStatus(
    input: Pick<
      CronJob,
      'agentId' | 'modelPolicy' | 'toolPolicy' | 'permissionPolicy' | 'agentSnapshot'
    >
  ): Promise<CronJobStatus> {
    if (!input.agentId) {
      return 'disabled'
    }
    return (await this.runtimeResolver.resolve(input)).status
  }

  private async captureSnapshotIfNeeded(
    input: Pick<
      CronJob,
      'agentId' | 'modelPolicy' | 'toolPolicy' | 'permissionPolicy' | 'agentSnapshot'
    >
  ): Promise<CronJobAgentSnapshot | null> {
    const shouldCapture =
      input.modelPolicy === 'pin_current' ||
      input.toolPolicy === 'snapshot' ||
      input.permissionPolicy === 'snapshot'
    if (!shouldCapture) {
      return null
    }
    return (await this.runtimeResolver.captureSnapshot(input.agentId)) ?? input.agentSnapshot
  }

  private async assertRunnable(job: CronJob): Promise<void> {
    const state = await this.computeJobState(job, Date.now(), true)
    if (!state.enabled || state.status !== 'ready') {
      throw new Error('Cron job is not runnable.')
    }
  }

  private async reconcileStoredSchedules(now: number): Promise<void> {
    for (const job of this.repository.listJobs()) {
      const state = await this.computeJobState(job, now, false)
      const agentSnapshot = keepStoredSnapshot(job, state.agentSnapshot)
      const nextRunAt =
        state.enabled &&
        state.status === 'ready' &&
        job.misfirePolicy === 'run_once' &&
        job.nextRunAt !== null &&
        job.nextRunAt <= now
          ? job.nextRunAt
          : state.nextRunAt
      if (
        job.enabled === state.enabled &&
        job.status === state.status &&
        job.nextRunAt === nextRunAt &&
        job.scheduleError === state.scheduleError &&
        JSON.stringify(job.agentSnapshot) === JSON.stringify(agentSnapshot)
      ) {
        continue
      }
      this.repository.updateJobComputedState(job.id, {
        enabled: state.enabled,
        status: state.status,
        nextRunAt,
        scheduleError: state.scheduleError,
        agentSnapshot,
        now
      })
    }
  }

  private async processDueRun(event: SchedulerRunDueEvent): Promise<void> {
    console.info('[CronJobs] Processing due run:', {
      jobId: event.jobId,
      runId: event.runId,
      scheduledAt: event.scheduledAt,
      reason: event.reason
    })
    const run = this.repository.getRun(event.runId)
    const job = this.repository.getJob(event.jobId)
    if (!run) {
      console.warn('[CronJobs] Ignoring unknown run from scheduler:', event.runId)
      return
    }
    if (!job) {
      this.repository.markRunFailed(event.runId, `Unknown cron job: ${event.jobId}`)
      return
    }

    try {
      await this.assertRunnable(job)
      console.info('[CronJobs] Dispatching due run to executor:', {
        jobId: job.id,
        runId: event.runId,
        jobName: job.name
      })
      await this.runExecutor.execute({
        runId: event.runId,
        job
      })
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      try {
        await this.failRunAndDeliver(event.runId, job, message)
      } catch (markError) {
        console.error('[CronJobs] Failed to mark run as failed:', markError)
      }
    }
  }

  private async drainQueuedRuns(): Promise<void> {
    if (this.drainingQueuedRuns) {
      this.pendingQueuedDrain = true
      return
    }
    this.drainingQueuedRuns = true
    try {
      const batchSize = 50
      do {
        this.pendingQueuedDrain = false
        let cursor: { queuedAt: number; id: string } | undefined
        while (true) {
          const queuedRuns = this.repository.listQueuedRuns(batchSize, cursor)
          if (queuedRuns.length === 0) {
            break
          }
          for (const run of queuedRuns) {
            await this.processDueRun({
              jobId: run.jobId,
              runId: run.id,
              scheduledAt: run.scheduledAt,
              reason: run.reason
            })
          }
          const last = queuedRuns[queuedRuns.length - 1]!
          cursor = { queuedAt: last.queuedAt, id: last.id }
          if (queuedRuns.length < batchSize) {
            break
          }
        }
      } while (this.pendingQueuedDrain)
    } finally {
      this.drainingQueuedRuns = false
    }
  }

  private async failRunAndDeliver(runId: string, job: CronJob, message: string): Promise<void> {
    const failed = this.repository.markRunFailed(runId, message)
    try {
      await this.deliveryRouter.deliver({ job, run: failed })
    } catch (error) {
      console.error('[CronJobs] Failed to deliver failed run:', error)
    }
  }
}

export { CronJobsRepository }
export { createCronJobRunSessionStarter } from './runSessionStarter'
export type {
  CronJobAgentCatalogPort,
  CronJobSessionLifecyclePort,
  CronJobSessionLookupPort,
  CronJobSessionTurnPort
} from './runSessionStarter'
export type { CronJobRunSessionStarter }
