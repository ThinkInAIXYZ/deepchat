import { describe, expect, it } from 'vitest'
import { toCronJobDeliveryReceipt } from '@/scheduler/repository'
import type { CronJobDeliveryRow } from '@/scheduler/data/tables/cronJobDeliveries'

function createDeliveryRow(overrides: Partial<CronJobDeliveryRow>): CronJobDeliveryRow {
  return {
    id: 'del-1',
    job_id: 'job-1',
    run_id: 'run-1',
    target_type: 'remote',
    target_json: JSON.stringify({
      type: 'remote',
      remoteId: 'rem-1',
      channelId: 'ch-1',
      mode: 'summary'
    }),
    status: 'success',
    remote_message_id: 'rmsg-1',
    error: null,
    created_at: 1000,
    updated_at: 1000,
    ...overrides
  }
}

describe('toCronJobDeliveryReceipt', () => {
  it('parses valid target_json', () => {
    const receipt = toCronJobDeliveryReceipt(createDeliveryRow({}))
    expect(receipt.target).toEqual({
      type: 'remote',
      remoteId: 'rem-1',
      channelId: 'ch-1',
      mode: 'summary'
    })
  })

  it.each(['{broken', 'null', '{}'])('falls back safely when target_json is %s', (targetJson) => {
    const receipt = toCronJobDeliveryReceipt(createDeliveryRow({ target_json: targetJson }))
    expect(receipt.target).toEqual({
      type: 'remote',
      remoteId: '',
      channelId: '',
      mode: 'summary'
    })
  })
})
