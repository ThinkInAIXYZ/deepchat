import { expect, it } from 'vitest'
import type { ChatMessageRecord } from '@shared/types/agent-interface'
import type { DimSessionBinding } from '@/session/data/tables/dimSessionBindings'
import { DimLegacyMigration, DimMigrationSourceChangedError } from '@/agent/dim/legacyMigration'
import { dimHistoryHash, dimHistoryPlan, type DimHistorySnapshot } from '@/agent/dim/historyImport'
import { dimDatabase } from './fixtures/database'

const binding = (): DimSessionBinding => ({
  sessionId: 'desktop',
  dimSessionId: 'native',
  branchId: 'main',
  generation: 1,
  cursor: '0',
  nextOrderSeq: 1,
  activeTurnId: null,
  assistantMessageId: null,
  status: 'idle'
})

const message = (id: string, metadata: string): ChatMessageRecord => ({
  id,
  sessionId: 'desktop',
  orderSeq: 1,
  role: 'user',
  content: JSON.stringify({
    text: 'question' + 'x'.repeat(300 * 1024),
    files: [],
    links: [],
    search: false,
    think: false
  }),
  status: 'sent',
  isContextEdge: 0,
  metadata,
  createdAt: 1,
  updatedAt: 1
})

const snapshot = (metadata: string): DimHistorySnapshot => ({
  formatVersion: 1,
  productSessionId: 'desktop',
  messages: [message('old-question', metadata)],
  summary: null,
  source: { kind: 'native-transition' }
})

it('resumes an interrupted old plan only when its baseline projection is exact', async () => {
  const database = dimDatabase()
  database.data.dimSessionBindingsTable.bind('desktop', 'native')
  const old = snapshot('{}')
  const plan = dimHistoryPlan(old)
  const record = database.data.dimSessionImportsTable.begin(binding(), plan)
  const calls: Array<{ method: string; params: any }> = []
  const host = {
    start: async () => ({
      call: async (method: string, params: any) => {
        calls.push({ method, params })
        if (method === 'session.deepchat_migration.status') return { sealed: false, uploaded: [0] }
        if (method === 'session.deepchat_migration.begin') return { sealed: false, uploaded: [0] }
        if (method === 'session.deepchat_migration.chunk') return { uploaded: params.index }
        if (method === 'session.deepchat_migration.commit') return { sealed: true, sequence: '7' }
        throw new Error(`Unexpected ${method}`)
      }
    })
  } as never
  const migration = new DimLegacyMigration({
    database: database.data,
    host,
    snapshot: async (_binding, baseline) =>
      baseline ? old : snapshot('{"dim":{"nonOperator":true}}')
  })
  await migration.prepare(binding())
  expect(record.digest).toBe(plan.digest)
  expect(calls.filter((call) => call.method === 'session.deepchat_migration.chunk')).toHaveLength(
    plan.chunks.length - 1
  )
  expect(
    calls.filter((call) => call.method === 'session.deepchat_migration.chunk')[0].params.index
  ).toBe(1)
  expect(database.data.dimSessionImportsTable.get(binding())).toMatchObject({ sealed: true })
  expect(calls).toContainEqual(
    expect.objectContaining({
      method: 'session.deepchat_migration.chunk',
      params: expect.objectContaining({
        payload: plan.chunks[1],
        checksum: dimHistoryHash(plan.chunks[1])
      })
    })
  )
})

it('still rejects a real source change when neither plan matches', async () => {
  const database = dimDatabase()
  database.data.dimSessionBindingsTable.bind('desktop', 'native')
  const old = snapshot('{}')
  const plan = dimHistoryPlan(old)
  database.data.dimSessionImportsTable.begin(binding(), plan)
  const host = {
    start: async () => ({
      call: async (method: string) => {
        if (method === 'session.deepchat_migration.status') return { sealed: false, uploaded: [0] }
        throw new Error(`Unexpected ${method}`)
      }
    })
  } as never
  const migration = new DimLegacyMigration({
    database: database.data,
    host,
    snapshot: async () => snapshot('{"changed":true}')
  })
  await expect(migration.prepare(binding())).rejects.toBeInstanceOf(DimMigrationSourceChangedError)
})
