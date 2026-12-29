import type {
  CronJob,
  CronJobDeliveryReceipt,
  CronJobDeliveryTarget,
  CronJobRun
} from '@shared/cronJobs'
import type { SessionWaitingInteraction } from '@/session/runtimeEvents'
import { CronJobsRepository } from './repository'

export interface CronJobDeliveryInput {
  job: CronJob
  run: CronJobRun
  // Set while the run waits for the user, before it has a result.
  waiting?: SessionWaitingInteraction
}

export interface CronJobRemoteDeliveryPort {
  deliverCronJobResult(
    input: CronJobDeliveryInput & {
      target: Extract<CronJobDeliveryTarget, { type: 'remote' }>
    }
  ): Promise<{ remoteMessageId?: string | null }>
}

export class CronJobDeliveryRouter {
  constructor(
    private readonly repository: CronJobsRepository,
    private readonly remoteDeliveryPort: CronJobRemoteDeliveryPort
  ) {}

  async deliver(input: CronJobDeliveryInput): Promise<CronJobDeliveryReceipt[]> {
    const targets = this.getTargets(input)
    return await Promise.all(targets.map((target) => this.deliverTarget(input, target)))
  }

  private getTargets({ job, run, waiting }: CronJobDeliveryInput): CronJobDeliveryTarget[] {
    if (waiting) {
      return job.delivery.notifyOnFailure ? job.delivery.targets : []
    }

    if (run.status === 'completed') {
      return job.delivery.suppressSuccessNotification ? [] : job.delivery.targets
    }

    if ((run.status === 'failed' || run.status === 'cancelled') && job.delivery.notifyOnFailure) {
      return job.delivery.targets
    }

    return []
  }

  private async deliverTarget(
    input: CronJobDeliveryInput,
    target: CronJobDeliveryTarget
  ): Promise<CronJobDeliveryReceipt> {
    try {
      const remoteMessageId = await this.dispatch(input, target)
      return this.repository.recordDelivery({
        jobId: input.job.id,
        runId: input.run.id,
        target,
        status: 'success',
        remoteMessageId
      })
    } catch (error) {
      return this.repository.recordDelivery({
        jobId: input.job.id,
        runId: input.run.id,
        target,
        status: 'failed',
        error: error instanceof Error ? error.message : String(error)
      })
    }
  }

  private async dispatch(
    input: CronJobDeliveryInput,
    target: CronJobDeliveryTarget
  ): Promise<string | null> {
    const result = await this.remoteDeliveryPort.deliverCronJobResult({
      ...input,
      target
    })
    return result.remoteMessageId ?? null
  }
}
