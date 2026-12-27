import { describe, expect, it, vi } from 'vitest'
import { cronJobsListDeliveriesRoute } from '@shared/contracts/routes/cronJobs.routes'
import { createRendererRouteContext } from '@/routes/routeRegistry'
import { CronJobsRepository, toCronJobDeliveryReceipt } from '@/scheduler/repository'
import { createSchedulerRoutes } from '@/scheduler/routes'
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
  it.each(['summary', 'full'] as const)('parses valid target_json with mode %s', (mode) => {
    const receipt = toCronJobDeliveryReceipt(
      createDeliveryRow({
        target_json: JSON.stringify({
          type: 'remote',
          remoteId: 'rem-1',
          channelId: 'ch-1',
          mode
        })
      })
    )
    expect(receipt?.target).toEqual({
      type: 'remote',
      remoteId: 'rem-1',
      channelId: 'ch-1',
      mode
    })
  })

  it.each([
    ['malformed json', '{broken'],
    ['null json', 'null'],
    ['empty object', '{}'],
    ['empty string', ''],
    [
      'empty remoteId',
      JSON.stringify({ type: 'remote', remoteId: '', channelId: 'ch-1', mode: 'summary' })
    ],
    [
      'empty channelId',
      JSON.stringify({ type: 'remote', remoteId: 'rem-1', channelId: '', mode: 'summary' })
    ],
    [
      'invalid type',
      JSON.stringify({ type: 'local', remoteId: 'rem-1', channelId: 'ch-1', mode: 'summary' })
    ],
    [
      'invalid mode',
      JSON.stringify({ type: 'remote', remoteId: 'rem-1', channelId: 'ch-1', mode: 'brief' })
    ]
  ])('returns null when target_json is %s', (_label, targetJson) => {
    expect(toCronJobDeliveryReceipt(createDeliveryRow({ target_json: targetJson }))).toBeNull()
  })
})

describe('CronJobsRepository delivery receipts', () => {
  it('skips damaged delivery receipts when listing through cronJobs.listDeliveries', async () => {
    const validSummaryRow = createDeliveryRow({ id: 'del-valid-1' })
    const validFullRow = createDeliveryRow({
      id: 'del-valid-2',
      target_json: JSON.stringify({
        type: 'remote',
        remoteId: 'rem-2',
        channelId: 'ch-2',
        mode: 'full'
      }),
      remote_message_id: 'rmsg-2'
    })
    const rows: CronJobDeliveryRow[] = [
      validSummaryRow,
      createDeliveryRow({ id: 'del-broken', target_json: '{broken' }),
      createDeliveryRow({ id: 'del-null', target_json: 'null' }),
      createDeliveryRow({ id: 'del-empty', target_json: '{}' }),
      createDeliveryRow({
        id: 'del-empty-ids',
        target_json: JSON.stringify({
          type: 'remote',
          remoteId: '',
          channelId: '',
          mode: 'summary'
        })
      }),
      validFullRow
    ]

    const database = {
      cronJobDeliveriesTable: {
        listByRun: vi.fn(() => rows)
      }
    }
    const repository = new CronJobsRepository(database as never)
    const routes = createSchedulerRoutes({
      listDeliveries: (runId: string) => repository.listDeliveriesByRun(runId)
    } as never)
    const listDeliveriesHandler = routes.get(cronJobsListDeliveriesRoute.name)
    expect(listDeliveriesHandler).toBeDefined()

    const output = await listDeliveriesHandler!(
      { runId: 'run-1' },
      createRendererRouteContext(1, 1)
    )
    const parsed = cronJobsListDeliveriesRoute.output.safeParse(output)
    expect(parsed.success).toBe(true)
    expect(output).toEqual({
      deliveries: [
        expect.objectContaining({
          id: 'del-valid-1',
          target: {
            type: 'remote',
            remoteId: 'rem-1',
            channelId: 'ch-1',
            mode: 'summary'
          }
        }),
        expect.objectContaining({
          id: 'del-valid-2',
          target: {
            type: 'remote',
            remoteId: 'rem-2',
            channelId: 'ch-2',
            mode: 'full'
          }
        })
      ]
    })
  })

  it('returns null from findDeliveryByRemoteMessageId for damaged or missing rows', () => {
    const validRow = createDeliveryRow({ id: 'del-valid', remote_message_id: 'rmsg-valid' })
    const damagedRow = createDeliveryRow({
      id: 'del-damaged',
      remote_message_id: 'rmsg-damaged',
      target_json: '{broken'
    })
    const emptyIdRow = createDeliveryRow({
      id: 'del-empty-id',
      remote_message_id: 'rmsg-empty-id',
      target_json: JSON.stringify({
        type: 'remote',
        remoteId: '',
        channelId: 'ch-1',
        mode: 'summary'
      })
    })
    const byRemoteId = new Map<string, CronJobDeliveryRow>([
      ['rmsg-valid', validRow],
      ['rmsg-damaged', damagedRow],
      ['rmsg-empty-id', emptyIdRow]
    ])

    const database = {
      cronJobDeliveriesTable: {
        findByRemoteMessageId: vi.fn((remoteMessageId: string) => byRemoteId.get(remoteMessageId))
      }
    }
    const repository = new CronJobsRepository(database as never)

    expect(repository.findDeliveryByRemoteMessageId('rmsg-valid')).toMatchObject({
      id: 'del-valid',
      target: {
        type: 'remote',
        remoteId: 'rem-1',
        channelId: 'ch-1',
        mode: 'summary'
      }
    })
    expect(repository.findDeliveryByRemoteMessageId('rmsg-damaged')).toBeNull()
    expect(repository.findDeliveryByRemoteMessageId('rmsg-empty-id')).toBeNull()
    expect(repository.findDeliveryByRemoteMessageId('rmsg-missing')).toBeNull()
  })
})
