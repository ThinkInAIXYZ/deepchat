import { afterEach, describe, expect, it, vi } from 'vitest'

const duckDbMocks = vi.hoisted(() => ({ create: vi.fn() }))
const vssMocks = vi.hoisted(() => ({ load: vi.fn() }))
const loadDuckDbMock = vi.hoisted(() => vi.fn())

vi.mock('@/lib/loadDuckDb', () => ({
  loadDuckDb: loadDuckDbMock
}))

vi.mock('@duckdb/node-api', () => ({
  DuckDBInstance: { create: duckDbMocks.create },
  DuckDBConnection: class {}
}))

vi.mock('@/memory/infra/legacyVssLoader', () => ({
  loadLegacyVss: vssMocks.load,
  escapeDuckDbSqlPath: (filePath: string) => filePath.replace(/\\/g, '\\\\').replace(/'/g, "''"),
  LegacyVssUnavailableError: class LegacyVssUnavailableError extends Error {}
}))

import { LegacyV1Reader, MigrationAbandonFence } from '@/memory/infra/legacyV1Reader'

function setupReader(responses: Array<Array<Record<string, unknown>>>) {
  const connection = {
    run: vi.fn(async () => undefined),
    runAndReadAll: vi.fn(async () => ({
      getRowObjectsJson: () => responses.shift() ?? []
    })),
    closeSync: vi.fn()
  }
  const instance = {
    connect: vi.fn(async () => connection),
    closeSync: vi.fn()
  }
  duckDbMocks.create.mockResolvedValue(instance)
  loadDuckDbMock.mockResolvedValue({ DuckDBInstance: { create: duckDbMocks.create } })
  return { connection, instance }
}

afterEach(() => {
  vi.restoreAllMocks()
  duckDbMocks.create.mockReset()
  vssMocks.load.mockReset()
  loadDuckDbMock.mockReset()
})

describe('LegacyV1Reader', () => {
  it.each([
    {
      name: 'missing columns',
      responses: [[{ column_name: 'provider' }]]
    },
    {
      name: 'duplicate rows',
      responses: [
        [{ column_name: 'provider' }, { column_name: 'model' }, { column_name: 'dim' }],
        [
          { provider: 'p', model: 'm', dim: 2 },
          { provider: 'p', model: 'm', dim: 2 }
        ]
      ]
    },
    {
      name: 'malformed fields',
      responses: [
        [{ column_name: 'provider' }, { column_name: 'model' }, { column_name: 'dim' }],
        [{ provider: '', model: 'm', dim: 0 }]
      ]
    }
  ])('returns null for $name', async ({ responses }) => {
    setupReader(responses)
    const fence = new MigrationAbandonFence()
    const reader = await LegacyV1Reader.open('/tmp/legacy.duckdb', 2, fence)

    await expect(reader.readEmbeddingIdentity(fence)).resolves.toBeNull()
  })

  it('rejects malformed vectors and non-increasing ids', async () => {
    const { connection } = setupReader([
      [{ memory_id: 'm1', embedding: [0.1] }],
      [{ memory_id: 'm1', embedding: [0.1, 0.2] }]
    ])
    const fence = new MigrationAbandonFence()
    const reader = await LegacyV1Reader.open('/tmp/legacy.duckdb', 2, fence)

    await expect(reader.readPage(null, fence)).rejects.toThrow('invalid legacy v1 embedding')
    await expect(reader.readPage('m1', fence)).rejects.toThrow('not strictly keyset ordered')
    expect(connection.closeSync).not.toHaveBeenCalled()
  })

  it('does not create a DuckDB instance when abandoned before loadDuckDb resolves', async () => {
    const { instance } = setupReader([])
    let resolveImport!: (module: unknown) => void
    loadDuckDbMock.mockReturnValue(
      new Promise((resolve) => {
        resolveImport = resolve
      })
    )
    const fence = new MigrationAbandonFence()

    const opening = LegacyV1Reader.open('/tmp/legacy.duckdb', 2, fence)
    fence.abandon()
    resolveImport({ DuckDBInstance: { create: duckDbMocks.create } })

    await expect(opening).rejects.toMatchObject({
      name: 'LegacyV1MigrationAbandonedError'
    })
    expect(duckDbMocks.create).not.toHaveBeenCalled()
    expect(instance.connect).not.toHaveBeenCalled()
  })
})
