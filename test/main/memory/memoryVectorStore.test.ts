import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const duckDbMocks = vi.hoisted(() => ({
  create: vi.fn()
}))
const loadDuckDbMock = vi.hoisted(() => vi.fn())

vi.mock('@/lib/loadDuckDb', () => ({
  loadDuckDb: loadDuckDbMock
}))

vi.mock('@duckdb/node-api', () => ({
  DuckDBInstance: { create: duckDbMocks.create },
  DuckDBConnection: class {},
  arrayValue: (values: number[]) => values
}))

import logger from '@shared/logger'
import { MigrationAbandonFence } from '@/memory/infra/legacyV1Reader'
import { loadLegacyVss } from '@/memory/infra/legacyVssLoader'
import {
  createMemoryVectorStorePaths,
  MemoryVectorStore,
  type MemoryVectorStorePaths
} from '@/memory/infra/memoryVectorStore'
import { readSafeMemoryVectorRowCount } from '@/memory/infra/memoryVectorStoreFormat'
import { isDuckDbFatalError } from '@/memory/infra/vectorStoreErrors'
import type { MemoryVectorRecord } from '@/memory/types'
import { app } from 'electron'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { gzipSync } from 'node:zlib'

const mutableApp = app as { isPackaged: boolean }

interface TestStore {
  connection: { run: ReturnType<typeof vi.fn> }
  vectorTable: string
  perfObserver?: { increment: ReturnType<typeof vi.fn>; observe: ReturnType<typeof vi.fn> }
  upsert(records: MemoryVectorRecord[]): Promise<void>
}

interface QueryableStore {
  connection: { runAndReadAll: ReturnType<typeof vi.fn> }
  vectorTable: string
  query: ReturnType<typeof vi.fn>
  queryByMemoryId(
    memoryId: string,
    options: { topK: number }
  ): Promise<Array<{ memoryId: string; distance: number }>>
}

interface ExactQueryableStore {
  connection: { runAndReadAll: ReturnType<typeof vi.fn> }
  vectorTable: string
  metric: 'cosine'
  query(
    embedding: number[],
    options: { topK: number }
  ): Promise<Array<{ memoryId: string; distance: number }>>
}

interface ListableStore {
  connection: { runAndReadAll: ReturnType<typeof vi.fn> }
  vectorTable: string
  listMemoryIds(afterId: string | null, limit: number): Promise<string[]>
}

function makeStore(onRun: (sql: string) => void = () => {}) {
  const calls: string[] = []
  const connection = {
    run: vi.fn(async (sql: string) => {
      calls.push(sql.trim().split(/[\s;]/)[0].toUpperCase())
      onRun(sql)
      return undefined
    })
  }
  const store = Object.create(MemoryVectorStore.prototype) as unknown as TestStore
  store.connection = connection
  store.vectorTable = 'memory_vector'
  return { store, calls, connection }
}

const records: MemoryVectorRecord[] = [{ memoryId: 'm1', embedding: [0.1, 0.2] }]
const EMB = { providerId: 'p', modelId: 'm' }

describe('MemoryVectorStore v2 format contract', () => {
  it('rejects malformed and unsafe row counts', () => {
    expect(readSafeMemoryVectorRowCount([{ row_count: '51' }], 'test')).toBe(51)
    expect(() => readSafeMemoryVectorRowCount([{ row_count: null }], 'test')).toThrow(
      'invalid test row count'
    )
    expect(() =>
      readSafeMemoryVectorRowCount([{ row_count: Number.MAX_SAFE_INTEGER + 1 }], 'test')
    ).toThrow('invalid test row count')
  })
})

describe('MemoryVectorStore.upsert transaction (C4, AC-4.2)', () => {
  it('does not call native rollback after a fatal DuckDB failure', async () => {
    const { store, calls } = makeStore((sql) => {
      if (sql.trim().toUpperCase().startsWith('INSERT')) {
        throw new Error('INTERNAL Error: database has been invalidated')
      }
    })

    await expect(store.upsert(records)).rejects.toThrow('database has been invalidated')

    expect(calls).toContain('BEGIN')
    expect(calls).not.toContain('ROLLBACK')
    expect(calls).not.toContain('COMMIT')
  })
})

describe('MemoryVectorStore.queryByMemoryId', () => {
  it('returns no neighbors when the source vector is missing or malformed', async () => {
    const connection = {
      runAndReadAll: vi.fn(async () => ({
        getRowObjectsJson: () => []
      }))
    }
    const store = Object.create(MemoryVectorStore.prototype) as QueryableStore
    store.connection = connection
    store.vectorTable = 'memory_vector'
    store.query = vi.fn(async () => [])

    await expect(store.queryByMemoryId('missing', { topK: 2 })).resolves.toEqual([])
    expect(store.query).not.toHaveBeenCalled()

    connection.runAndReadAll.mockResolvedValueOnce({
      getRowObjectsJson: () => [{ embedding: ['bad'] }]
    })
    await expect(store.queryByMemoryId('bad', { topK: 2 })).resolves.toEqual([])
    expect(store.query).not.toHaveBeenCalled()
  })
})

describe('MemoryVectorStore.query exact scan', () => {
  it('uses core array distance ordering without VSS statements', async () => {
    const connection = {
      runAndReadAll: vi.fn(async (_sql: string, _params: unknown[]) => ({
        getRowObjectsJson: () => [
          { memory_id: 'm2', distance: 0.1 },
          { memory_id: 'm1', distance: 0.2 }
        ]
      }))
    }
    const store = Object.create(MemoryVectorStore.prototype) as ExactQueryableStore
    store.connection = connection
    store.vectorTable = 'memory_vector'
    store.metric = 'cosine'

    await expect(store.query([0.1, 0.2], { topK: 2 })).resolves.toEqual([
      { memoryId: 'm2', distance: 0.1 },
      { memoryId: 'm1', distance: 0.2 }
    ])
    const sql = String(connection.runAndReadAll.mock.calls[0][0])
    expect(sql).toContain('array_cosine_distance')
    expect(sql).toContain('ORDER BY distance')
    expect(sql).not.toMatch(/LOAD|INSTALL|HNSW/i)
  })
})

describe('MemoryVectorStore.listMemoryIds', () => {
  it('uses keyset pagination and a bounded limit', async () => {
    const connection = {
      runAndReadAll: vi.fn(async () => ({
        getRowObjectsJson: () => [{ memory_id: 'm2' }, { memory_id: 'm3' }]
      }))
    }
    const store = Object.create(MemoryVectorStore.prototype) as ListableStore
    store.connection = connection
    store.vectorTable = 'memory_vector'

    await expect(store.listMemoryIds('m1', 2)).resolves.toEqual(['m2', 'm3'])

    expect(connection.runAndReadAll).toHaveBeenCalledWith(
      expect.stringContaining('memory_id > ?'),
      ['m1', 2]
    )
  })
})

interface EmbeddingMeta {
  provider: string
  model: string
  dim: number
  formatVersion: number
}

interface OpenableStore {
  usable: boolean
  vectorTable: string
  metaTable: string
  dbPath: string
  connection: { runAndReadAll: ReturnType<typeof vi.fn> }
  connect(): Promise<void>
  open(expectedDim: number, embedding: { providerId: string; modelId: string }): Promise<void>
  isUsable(): boolean
}

interface VssLoadableStore {
  dbPath: string
  connection: { run: ReturnType<typeof vi.fn> }
  loadVss(): Promise<void>
}

function v2SchemaRows(dimensions: number, includeFormatVersion = true) {
  return [
    { table_name: 'memory_vector', column_name: 'memory_id', data_type: 'VARCHAR' },
    {
      table_name: 'memory_vector',
      column_name: 'embedding',
      data_type: `FLOAT[${dimensions}]`
    },
    { table_name: 'embedding_meta', column_name: 'provider', data_type: 'VARCHAR' },
    { table_name: 'embedding_meta', column_name: 'model', data_type: 'VARCHAR' },
    { table_name: 'embedding_meta', column_name: 'dim', data_type: 'INTEGER' },
    ...(includeFormatVersion
      ? [
          {
            table_name: 'embedding_meta',
            column_name: 'format_version',
            data_type: 'INTEGER'
          }
        ]
      : [])
  ]
}

function mockV2DuckDbLifecycle(
  paths: MemoryVectorStorePaths,
  options: {
    dimensions?: number
    includeFormatVersion?: boolean
    failFinalOpen?: boolean
    finalOpenError?: Error
    currentReadError?: Error
    onFinalOpen?: () => void
    leaveStagingWal?: boolean
    legacyRows?: MemoryVectorRecord[]
    legacyMetaRows?: Array<{ provider: unknown; model: unknown; dim: unknown }>
    legacyMetaColumns?: string[]
    legacyReadError?: Error
    legacyReadGate?: Promise<void>
    onLegacyRead?: () => void
    beforeLegacyPage?: (pageIndex: number) => Promise<void> | void
    failTargetInsert?: Error
    targetRowCountOverride?: number
    stagingRunError?: Error
    stagingCloseError?: Error
  } = {}
) {
  const dimensions = options.dimensions ?? 2
  const sql: string[] = []
  const legacySql: string[] = []
  const connections: Array<{ closeSync: ReturnType<typeof vi.fn> }> = []
  let targetRowCount = 0
  let legacyPageIndex = 0
  duckDbMocks.create.mockImplementation(async (dbPath: string) => {
    if (dbPath === ':memory:') {
      const connection = {
        run: vi.fn(async (statement: string) => {
          legacySql.push(statement)
          return undefined
        }),
        runAndReadAll: vi.fn(async (statement: string, params: unknown[] = []) => {
          legacySql.push(statement)
          options.onLegacyRead?.()
          if (options.legacyReadGate) await options.legacyReadGate
          if (options.legacyReadError) throw options.legacyReadError
          if (statement.includes('information_schema.columns')) {
            return {
              getRowObjectsJson: () =>
                (options.legacyMetaColumns ?? ['provider', 'model', 'dim']).map((column_name) => ({
                  column_name
                }))
            }
          }
          if (statement.includes('SELECT provider, model, dim')) {
            return {
              getRowObjectsJson: () =>
                options.legacyMetaRows ?? [{ provider: 'p', model: 'm', dim: dimensions }]
            }
          }
          const rows = options.legacyRows ?? []
          if (statement.includes('count(*) AS row_count')) {
            return { getRowObjectsJson: () => [{ row_count: rows.length }] }
          }
          await options.beforeLegacyPage?.(legacyPageIndex++)
          const afterId = statement.includes('memory_id > ?') ? String(params[0]) : null
          const limit = Number(params[params.length - 1])
          const page = rows
            .filter((row) => afterId === null || row.memoryId > afterId)
            .slice(0, limit)
            .map((row) => ({ memory_id: row.memoryId, embedding: row.embedding }))
          return { getRowObjectsJson: () => page }
        }),
        closeSync: vi.fn()
      }
      connections.push(connection)
      return {
        connect: vi.fn(async () => connection),
        closeSync: vi.fn()
      }
    }
    if (dbPath === paths.current && (options.finalOpenError || options.failFinalOpen)) {
      throw options.finalOpenError ?? new Error('final open failed')
    }
    if (!fs.existsSync(dbPath)) fs.writeFileSync(dbPath, '')
    if (dbPath === paths.current) options.onFinalOpen?.()
    const connection = {
      run: vi.fn(async (statement: string, params: unknown[] = []) => {
        sql.push(statement)
        if (dbPath === paths.staging && options.stagingRunError) {
          throw options.stagingRunError
        }
        if (statement.includes('INSERT INTO memory_vector')) {
          if (options.failTargetInsert) throw options.failTargetInsert
          targetRowCount += params.length / 2
        }
        if (statement.includes('CHECKPOINT') && options.leaveStagingWal) {
          fs.writeFileSync(`${paths.staging}.wal`, 'wal')
        }
        return undefined
      }),
      runAndReadAll: vi.fn(async (statement: string) => {
        if (dbPath === paths.current && options.currentReadError) throw options.currentReadError
        return {
          getRowObjectsJson: () => {
            if (statement.includes('information_schema.columns')) {
              return v2SchemaRows(dimensions, options.includeFormatVersion ?? true)
            }
            if (statement.includes('count(*) AS row_count')) {
              return [{ row_count: options.targetRowCountOverride ?? targetRowCount }]
            }
            return [
              {
                provider: 'p',
                model: 'm',
                dim: dimensions,
                format_version: 2
              }
            ]
          }
        }
      }),
      closeSync: vi.fn(() => {
        if (dbPath === paths.staging && options.stagingCloseError) {
          throw options.stagingCloseError
        }
      })
    }
    connections.push(connection)
    return {
      connect: vi.fn(async () => connection),
      closeSync: vi.fn()
    }
  })
  return { sql, legacySql, connections }
}

async function setupRealFileSystem() {
  const actualFs = await vi.importActual<typeof import('node:fs')>('node:fs')
  const bundledVssPath = path.join(
    app.getAppPath(),
    'runtime',
    'duckdb',
    'extensions',
    'vss.duckdb_extension'
  )
  vi.spyOn(fs, 'existsSync').mockImplementation((target) =>
    String(target) === bundledVssPath ? true : actualFs.existsSync(target)
  )
  vi.spyOn(fs, 'readFileSync').mockImplementation(actualFs.readFileSync)
  vi.spyOn(fs, 'readdirSync').mockImplementation(actualFs.readdirSync)
  vi.spyOn(fs, 'writeFileSync').mockImplementation(actualFs.writeFileSync)
  vi.spyOn(fs, 'mkdirSync').mockImplementation(actualFs.mkdirSync)
  vi.spyOn(fs, 'rmSync').mockImplementation(actualFs.rmSync)
  vi.spyOn(fs, 'renameSync').mockImplementation(actualFs.renameSync)
  return actualFs
}

function makeOpenableStore(opts: { meta?: EmbeddingMeta | null }) {
  const store = Object.create(MemoryVectorStore.prototype) as unknown as OpenableStore
  store.usable = true
  store.vectorTable = 'memory_vector'
  store.metaTable = 'embedding_meta'
  store.dbPath = '/tmp/agent-x.duckdb'
  store.connection = {
    runAndReadAll: vi.fn(async (sql: string) => {
      if (sql.includes('information_schema.columns')) {
        const rows = [
          { table_name: 'memory_vector', column_name: 'memory_id', data_type: 'VARCHAR' },
          { table_name: 'memory_vector', column_name: 'embedding', data_type: 'FLOAT[2]' },
          ...(opts.meta === undefined
            ? []
            : [
                { table_name: 'embedding_meta', column_name: 'provider', data_type: 'VARCHAR' },
                { table_name: 'embedding_meta', column_name: 'model', data_type: 'VARCHAR' },
                { table_name: 'embedding_meta', column_name: 'dim', data_type: 'INTEGER' },
                {
                  table_name: 'embedding_meta',
                  column_name: 'format_version',
                  data_type: 'INTEGER'
                }
              ])
        ]
        return { getRowObjectsJson: () => rows }
      }
      return {
        getRowObjectsJson: () =>
          opts.meta
            ? [
                {
                  provider: opts.meta.provider,
                  model: opts.meta.model,
                  dim: opts.meta.dim,
                  format_version: opts.meta.formatVersion
                }
              ]
            : []
      }
    })
  }
  store.connect = async () => undefined
  return store
}

function makeVssLoadableStore(
  onRun: (sql: string) => void = () => {},
  dbPath = '/tmp/agent.duckdb'
) {
  const connection = {
    run: vi.fn(async (sql: string) => {
      onRun(sql)
      return undefined
    })
  }
  return {
    dbPath,
    connection,
    loadVss: () => loadLegacyVss(connection, dbPath)
  } satisfies VssLoadableStore
}

async function setupPackagedBase64Fixture(asset: Buffer) {
  const actualFs = await vi.importActual<typeof import('node:fs')>('node:fs')
  const mockedPromises = fs.promises as typeof fs.promises & {
    rename: typeof actualFs.promises.rename
    rm: typeof actualFs.promises.rm
  }
  mockedPromises.rename ??= vi.fn()
  mockedPromises.rm ??= vi.fn()
  const userDataDir = actualFs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-vss-user-data-'))
  const originalExistsSync = actualFs.existsSync
  const originalReadFile = actualFs.promises.readFile
  vi.spyOn(app, 'getPath').mockReturnValue(userDataDir)
  vi.spyOn(fs, 'existsSync').mockImplementation((target) => {
    const filePath = String(target)
    if (/(^|[/\\])runtime[/\\]duckdb[/\\]extensions[/\\]vss\.duckdb_extension$/.test(filePath)) {
      return false
    }
    if (
      /(^|[/\\])runtime[/\\]duckdb[/\\]extensions[/\\]vss\.duckdb_extension\.b64$/.test(filePath)
    ) {
      return true
    }
    return originalExistsSync(target)
  })
  const readFile = vi.spyOn(fs.promises, 'readFile').mockImplementation((async (
    target,
    options
  ) => {
    if (String(target).endsWith('vss.duckdb_extension.b64')) return asset
    return originalReadFile(target, options)
  }) as typeof fs.promises.readFile)
  const mkdir = vi
    .spyOn(fs.promises, 'mkdir')
    .mockImplementation(actualFs.promises.mkdir as typeof fs.promises.mkdir)
  const writeFile = vi
    .spyOn(fs.promises, 'writeFile')
    .mockImplementation(actualFs.promises.writeFile as typeof fs.promises.writeFile)
  const rename = vi
    .spyOn(mockedPromises, 'rename')
    .mockImplementation(actualFs.promises.rename as typeof fs.promises.rename)
  vi.spyOn(mockedPromises, 'rm').mockImplementation(actualFs.promises.rm as typeof fs.promises.rm)

  return { actualFs, userDataDir, readFile, mkdir, writeFile, rename }
}

beforeEach(() => {
  loadDuckDbMock.mockResolvedValue({
    DuckDBInstance: { create: duckDbMocks.create },
    arrayValue: (values: number[]) => values
  })
})

afterEach(() => {
  mutableApp.isPackaged = false
  duckDbMocks.create.mockReset()
  loadDuckDbMock.mockReset()
  vi.restoreAllMocks()
})

describe('DuckDB fatal error classification', () => {
  it.each([
    new Error('INTERNAL Error: assertion failed'),
    new Error('Fatal Error: database is corrupted'),
    new Error('Database has been invalidated'),
    new Error('Failed to add to the HNSW index: Duplicate keys not allowed')
  ])('classifies terminal native failures', (error) => {
    expect(isDuckDbFatalError(error)).toBe(true)
  })

  it('walks causes without classifying ordinary IO and validation errors', () => {
    expect(isDuckDbFatalError(new Error('wrapper', { cause: new Error('INTERNAL Error') }))).toBe(
      true
    )
    expect(isDuckDbFatalError(new Error('EBUSY: file locked'))).toBe(false)
    expect(isDuckDbFatalError(new Error('format_version mismatch'))).toBe(false)
  })
})

describe('MemoryVectorStore v2 staged publish', () => {
  it.each([
    {
      name: 'same-dimension model change',
      legacyMetaRows: [{ provider: 'p', model: 'old-model', dim: 2 }]
    },
    {
      name: 'provider change',
      legacyMetaRows: [{ provider: 'old-provider', model: 'm', dim: 2 }]
    },
    {
      name: 'dimension change',
      legacyMetaRows: [{ provider: 'p', model: 'm', dim: 4 }]
    },
    {
      name: 'duplicate metadata',
      legacyMetaRows: [
        { provider: 'p', model: 'm', dim: 2 },
        { provider: 'p', model: 'm', dim: 2 }
      ]
    },
    {
      name: 'malformed metadata',
      legacyMetaRows: [{ provider: '', model: 'm', dim: 2 }]
    }
  ])('safely rebuilds instead of preserving on $name', async ({ legacyMetaRows }) => {
    const actualFs = await setupRealFileSystem()
    const root = actualFs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-memory-meta-rebuild-'))
    const paths = createMemoryVectorStorePaths(root, 'agent-a')
    fs.writeFileSync(paths.legacy, 'legacy')
    const { legacySql, sql } = mockV2DuckDbLifecycle(paths, {
      legacyRows: [{ memoryId: 'm1', embedding: [0.1, 0.2] }],
      legacyMetaRows
    })

    try {
      const store = await MemoryVectorStore.create(paths, 2, EMB)

      expect(store.isUsable()).toBe(true)
      expect(fs.existsSync(paths.current)).toBe(true)
      expect(fs.existsSync(paths.legacy)).toBe(false)
      expect(legacySql.some((statement) => statement.includes('SELECT memory_id'))).toBe(false)
      expect(sql.some((statement) => statement.includes('INSERT INTO memory_vector'))).toBe(false)
      await store.close()
    } finally {
      actualFs.rmSync(root, { recursive: true, force: true })
    }
  })

  it('fences a preserve timeout so a late read cannot resume migration side effects', async () => {
    vi.useFakeTimers()
    const actualFs = await setupRealFileSystem()
    const root = actualFs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-memory-preserve-timeout-'))
    const paths = createMemoryVectorStorePaths(root, 'agent-a')
    fs.writeFileSync(paths.legacy, 'legacy')
    let releaseRead!: () => void
    const readGate = new Promise<void>((resolve) => {
      releaseRead = resolve
    })
    let notifyReadStarted!: () => void
    const readStarted = new Promise<void>((resolve) => {
      notifyReadStarted = resolve
    })
    const { connections } = mockV2DuckDbLifecycle(paths, {
      legacyRows: [{ memoryId: 'm1', embedding: [0.1, 0.2] }],
      legacyReadGate: readGate,
      onLegacyRead: notifyReadStarted
    })

    try {
      const pending = MemoryVectorStore.create(paths, 2, EMB)
      const rejection = expect(pending).rejects.toMatchObject({
        name: 'MemoryVectorStoreQuarantineRequiredError'
      })
      await readStarted
      await vi.advanceTimersByTimeAsync(60_000)
      await rejection

      releaseRead()
      await vi.runAllTimersAsync()
      await Promise.resolve()
      expect(fs.existsSync(paths.legacy)).toBe(true)
      expect(fs.existsSync(paths.staging)).toBe(false)
      expect(fs.existsSync(paths.current)).toBe(false)
      expect(connections.every((connection) => !connection.closeSync.mock.calls.length)).toBe(true)
    } finally {
      vi.useRealTimers()
      actualFs.rmSync(root, { recursive: true, force: true })
    }
  })

  it('allows the terminal layer to re-persist marker after a fresh publish failure', async () => {
    const actualFs = await setupRealFileSystem()
    const root = actualFs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-memory-marker-retry-'))
    const paths = createMemoryVectorStorePaths(root, 'agent-a')
    fs.writeFileSync(paths.quarantine, 'old')
    mockV2DuckDbLifecycle(paths, { leaveStagingWal: true })

    try {
      await expect(MemoryVectorStore.create(paths, 2, EMB)).rejects.toMatchObject({
        name: 'MemoryVectorStoreTerminalRecoveryError',
        message: expect.stringContaining('staged v2 WAL remains')
      })
      expect(fs.existsSync(paths.quarantine)).toBe(false)
      expect(fs.existsSync(paths.current)).toBe(false)

      MemoryVectorStore.markQuarantined(paths)
      duckDbMocks.create.mockReset()
      mockV2DuckDbLifecycle(paths)
      const store = await MemoryVectorStore.create(paths, 2, EMB)
      expect(store.isUsable()).toBe(true)
      expect(fs.existsSync(paths.current)).toBe(true)
      expect(fs.existsSync(paths.quarantine)).toBe(false)
      await store.close()
    } finally {
      actualFs.rmSync(root, { recursive: true, force: true })
    }
  })

  it.each([
    {
      name: 'staging residue',
      createResidue: (paths: MemoryVectorStorePaths) => [paths.staging],
      busyPath: (paths: MemoryVectorStorePaths) => paths.staging
    },
    {
      name: 'legacy WAL recovery',
      createResidue: (paths: MemoryVectorStorePaths) => [paths.legacy, `${paths.legacy}.wal`],
      busyPath: (paths: MemoryVectorStorePaths) => `${paths.legacy}.wal`
    },
    {
      name: 'orphan current WAL recovery',
      createResidue: (paths: MemoryVectorStorePaths) => [`${paths.current}.wal`],
      busyPath: (paths: MemoryVectorStorePaths) => `${paths.current}.wal`
    }
  ])('makes $name cleanup failure terminal before opening DuckDB', async (testCase) => {
    const actualFs = await setupRealFileSystem()
    const root = actualFs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-memory-cleanup-failure-'))
    const paths = createMemoryVectorStorePaths(root, 'agent-a')
    for (const filePath of testCase.createResidue(paths)) fs.writeFileSync(filePath, 'old')
    const busyPath = testCase.busyPath(paths)
    vi.mocked(fs.rmSync).mockImplementation((target, options) => {
      if (String(target) === busyPath) {
        throw Object.assign(new Error('file busy'), { code: 'EBUSY' })
      }
      return actualFs.rmSync(target, options)
    })

    try {
      await expect(MemoryVectorStore.create(paths, 2, EMB)).rejects.toMatchObject({
        name: 'MemoryVectorStoreTerminalRecoveryError'
      })
      expect(duckDbMocks.create).not.toHaveBeenCalled()
    } finally {
      actualFs.rmSync(root, { recursive: true, force: true })
    }
  })

  it.each([
    {
      name: 'current v2 open',
      residue: (paths: MemoryVectorStorePaths) => [paths.current, paths.legacy]
    },
    {
      name: 'quarantine marker sweep',
      residue: (paths: MemoryVectorStorePaths) => [
        paths.current,
        paths.legacy,
        paths.staging,
        paths.quarantine
      ]
    },
    {
      name: 'legacy v1 preserve',
      residue: (paths: MemoryVectorStorePaths) => [paths.legacy]
    }
  ])(
    'propagates DuckDB load failure without recovery side effects during $name',
    async ({ residue }) => {
      const actualFs = await setupRealFileSystem()
      const root = actualFs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-memory-load-failure-'))
      const paths = createMemoryVectorStorePaths(root, 'agent-a')
      const files = residue(paths)
      for (const filePath of files) fs.writeFileSync(filePath, `intact:${filePath}`)
      const loadError = new Error('Cannot find module @duckdb/node-api')
      loadDuckDbMock.mockRejectedValue(loadError)

      try {
        await expect(MemoryVectorStore.create(paths, 2, EMB)).rejects.toBe(loadError)
        expect(duckDbMocks.create).not.toHaveBeenCalled()
        for (const filePath of files) {
          expect(fs.existsSync(filePath)).toBe(true)
          expect(fs.readFileSync(filePath, 'utf8')).toBe(`intact:${filePath}`)
        }
        expect(fs.existsSync(paths.quarantine)).toBe(files.includes(paths.quarantine))
      } finally {
        actualFs.rmSync(root, { recursive: true, force: true })
      }
    }
  )

  it('retains a deleted agent marker when its startup file sweep is blocked', async () => {
    const actualFs = await setupRealFileSystem()
    const root = actualFs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-memory-sweep-blocked-'))
    const paths = createMemoryVectorStorePaths(root, 'deleted-agent')
    fs.writeFileSync(paths.current, 'old')
    fs.writeFileSync(paths.quarantine, 'old')
    const logError = vi.spyOn(logger, 'error').mockImplementation(() => undefined)
    vi.mocked(fs.rmSync).mockImplementation((target, options) => {
      if (String(target) === paths.current) {
        throw Object.assign(new Error('current busy'), { code: 'EBUSY' })
      }
      return actualFs.rmSync(target, options)
    })

    try {
      MemoryVectorStore.recoverQuarantinedStores(root)

      expect(fs.existsSync(paths.current)).toBe(true)
      expect(fs.existsSync(paths.quarantine)).toBe(true)
      expect(logError).toHaveBeenCalledWith(
        expect.stringContaining('startup quarantine sweep deferred')
      )
    } finally {
      actualFs.rmSync(root, { recursive: true, force: true })
    }
  })

  it('does not quarantine a preserved store after the rename commit point', async () => {
    const actualFs = await setupRealFileSystem()
    const root = actualFs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-memory-preserve-commit-'))
    const paths = createMemoryVectorStorePaths(root, 'agent-a')
    fs.writeFileSync(paths.legacy, 'legacy')
    mockV2DuckDbLifecycle(paths, {
      legacyRows: [{ memoryId: 'm1', embedding: [0.1, 0.2] }],
      failFinalOpen: true
    })

    try {
      await expect(MemoryVectorStore.create(paths, 2, EMB)).rejects.toMatchObject({
        name: 'MemoryVectorStorePostCommitError'
      })
      expect(fs.existsSync(paths.current)).toBe(true)
      expect(fs.existsSync(paths.staging)).toBe(false)
      expect(fs.existsSync(paths.legacy)).toBe(true)
      expect(fs.existsSync(paths.quarantine)).toBe(false)
    } finally {
      actualFs.rmSync(root, { recursive: true, force: true })
    }
  })
})

describe('MemoryVectorStore.open identity guard (C5, AC-5.2/5.3)', () => {
  it('disables and warns when the stored dim differs', async () => {
    const warn = vi.spyOn(logger, 'warn').mockImplementation(() => undefined)
    const store = makeOpenableStore({
      meta: { provider: 'p', model: 'm', dim: 4, formatVersion: 2 }
    })
    await store.open(2, EMB)
    expect(store.isUsable()).toBe(false)
    expect(warn).toHaveBeenCalledTimes(1)
    warn.mockRestore()
  })
})

describe('Legacy VSS loading', () => {
  it('fails closed in packaged builds when the bundled extension is missing', async () => {
    mutableApp.isPackaged = true
    vi.spyOn(fs, 'existsSync').mockReturnValue(false)
    const error = vi.spyOn(logger, 'error').mockImplementation(() => undefined)
    const store = makeVssLoadableStore()

    await expect(store.loadVss()).rejects.toThrow(/bundled VSS extension missing/)

    expect(store.connection.run).not.toHaveBeenCalledWith('INSTALL vss;')
    expect(error).toHaveBeenCalled()
  })

  it('keeps shared VSS materialization neutral to each migration fence', async () => {
    mutableApp.isPackaged = true
    const asset = Buffer.from(
      gzipSync(Buffer.from('fence-neutral duckdb extension body')).toString('base64'),
      'utf8'
    )
    const { actualFs, userDataDir, readFile } = await setupPackagedBase64Fixture(asset)
    let releaseRead!: () => void
    let notifyReadStarted!: () => void
    const readStarted = new Promise<void>((resolve) => {
      notifyReadStarted = resolve
    })
    const readGate = new Promise<void>((resolve) => {
      releaseRead = resolve
    })
    readFile.mockImplementation(async () => {
      notifyReadStarted()
      await readGate
      return asset
    })
    vi.spyOn(logger, 'info').mockImplementation(() => undefined)
    const firstConnection = { run: vi.fn(async () => undefined as never) }
    const secondConnection = { run: vi.fn(async () => undefined as never) }
    const firstFence = new MigrationAbandonFence()
    const secondFence = new MigrationAbandonFence()

    try {
      const first = loadLegacyVss(firstConnection, path.join(userDataDir, 'a.duckdb'), firstFence)
      const second = loadLegacyVss(
        secondConnection,
        path.join(userDataDir, 'b.duckdb'),
        secondFence
      )
      await readStarted
      firstFence.abandon()
      releaseRead()

      await expect(first).rejects.toMatchObject({ name: 'LegacyV1MigrationAbandonedError' })
      await expect(second).resolves.toBeUndefined()
      expect(readFile).toHaveBeenCalledTimes(1)
      expect(firstConnection.run).not.toHaveBeenCalled()
      expect(secondConnection.run).toHaveBeenCalledWith(expect.stringMatching(/^LOAD /))
    } finally {
      actualFs.rmSync(userDataDir, { recursive: true, force: true })
    }
  })

  it('drops failed packaged base64 materialization promises so the next open can retry', async () => {
    mutableApp.isPackaged = true
    const actualFs = await vi.importActual<typeof import('node:fs')>('node:fs')
    const mockedPromises = fs.promises as typeof fs.promises & {
      rename: typeof actualFs.promises.rename
      rm: typeof actualFs.promises.rm
    }
    mockedPromises.rename ??= vi.fn()
    mockedPromises.rm ??= vi.fn()
    const userDataDir = actualFs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-vss-user-data-'))
    const asset = Buffer.from(
      gzipSync(Buffer.from('retry duckdb extension body')).toString('base64'),
      'utf8'
    )
    const originalExistsSync = actualFs.existsSync
    vi.spyOn(app, 'getPath').mockReturnValue(userDataDir)
    vi.spyOn(fs, 'existsSync').mockImplementation((target) => {
      const filePath = String(target)
      if (/(^|[/\\])runtime[/\\]duckdb[/\\]extensions[/\\]vss\.duckdb_extension$/.test(filePath)) {
        return false
      }
      if (
        /(^|[/\\])runtime[/\\]duckdb[/\\]extensions[/\\]vss\.duckdb_extension\.b64$/.test(filePath)
      ) {
        return true
      }
      return originalExistsSync(target)
    })
    const readFile = vi
      .spyOn(fs.promises, 'readFile')
      .mockRejectedValueOnce(new Error('transient read failure'))
      .mockResolvedValueOnce(asset)
    vi.spyOn(fs.promises, 'mkdir').mockImplementation(
      actualFs.promises.mkdir as typeof fs.promises.mkdir
    )
    vi.spyOn(fs.promises, 'writeFile').mockImplementation(
      actualFs.promises.writeFile as typeof fs.promises.writeFile
    )
    vi.spyOn(mockedPromises, 'rename').mockImplementation(
      actualFs.promises.rename as typeof fs.promises.rename
    )
    vi.spyOn(mockedPromises, 'rm').mockImplementation(actualFs.promises.rm as typeof fs.promises.rm)
    vi.spyOn(logger, 'error').mockImplementation(() => undefined)
    vi.spyOn(logger, 'info').mockImplementation(() => undefined)

    try {
      const first = makeVssLoadableStore(undefined, path.join(userDataDir, 'a.duckdb'))
      await expect(first.loadVss()).rejects.toThrow('transient read failure')

      const second = makeVssLoadableStore(undefined, path.join(userDataDir, 'b.duckdb'))
      await second.loadVss()
      const loadSql = second.connection.run.mock.calls[0][0] as string
      const [, loadedPath] = loadSql.match(/LOAD '([^']+)'/) ?? []

      expect(loadedPath).toBeTruthy()
      expect(actualFs.readFileSync(loadedPath!)).toEqual(Buffer.from('retry duckdb extension body'))
      expect(readFile).toHaveBeenCalledTimes(2)
    } finally {
      actualFs.rmSync(userDataDir, { recursive: true, force: true })
    }
  })

  it('fails closed in packaged builds when base64 materialization contains corrupt gzip data', async () => {
    mutableApp.isPackaged = true
    const asset = Buffer.from(Buffer.from('not a gzip payload').toString('base64'), 'utf8')
    const { actualFs, userDataDir } = await setupPackagedBase64Fixture(asset)
    vi.spyOn(logger, 'error').mockImplementation(() => undefined)
    const store = makeVssLoadableStore(undefined, path.join(userDataDir, 'agent.duckdb'))

    try {
      await expect(store.loadVss()).rejects.toThrow()
      expect(store.connection.run).not.toHaveBeenCalledWith('INSTALL vss;')
    } finally {
      actualFs.rmSync(userDataDir, { recursive: true, force: true })
    }
  })

  it('classifies migration materialization failures as safely unavailable before native load', async () => {
    mutableApp.isPackaged = true
    const asset = Buffer.from(Buffer.from('not a gzip payload').toString('base64'), 'utf8')
    const { actualFs, userDataDir } = await setupPackagedBase64Fixture(asset)
    const connection = { run: vi.fn(async () => undefined as never) }
    const fence = new MigrationAbandonFence()

    try {
      await expect(
        loadLegacyVss(connection, path.join(userDataDir, 'agent.duckdb'), fence)
      ).rejects.toMatchObject({ name: 'LegacyVssUnavailableError' })
      expect(connection.run).not.toHaveBeenCalled()
    } finally {
      actualFs.rmSync(userDataDir, { recursive: true, force: true })
    }
  })

  it('fails closed in packaged builds when the bundled extension cannot load', async () => {
    mutableApp.isPackaged = true
    vi.spyOn(fs, 'existsSync').mockReturnValue(true)
    vi.spyOn(logger, 'error').mockImplementation(() => undefined)
    const store = makeVssLoadableStore((sql) => {
      if (sql.includes('LOAD')) throw new Error('bad extension')
    })

    await expect(store.loadVss()).rejects.toThrow('bad extension')

    expect(store.connection.run).toHaveBeenCalledTimes(1)
    expect(store.connection.run).not.toHaveBeenCalledWith('INSTALL vss;')
  })

  it('stops after a native load settles when the migration fence was abandoned', async () => {
    mutableApp.isPackaged = true
    vi.spyOn(fs, 'existsSync').mockReturnValue(true)
    vi.spyOn(logger, 'error').mockImplementation(() => undefined)
    let releaseLoad!: () => void
    let markLoadStarted!: () => void
    const loadStarted = new Promise<void>((resolve) => {
      markLoadStarted = resolve
    })
    const loadGate = new Promise<void>((resolve) => {
      releaseLoad = resolve
    })
    const connection = {
      run: vi.fn(async (sql: string) => {
        if (sql.startsWith('LOAD ')) {
          markLoadStarted()
          await loadGate
        }
        return undefined as never
      })
    }
    const fence = new MigrationAbandonFence()
    const pendingLoad = loadLegacyVss(connection, '/tmp/legacy.duckdb', fence)
    const rejection = expect(pendingLoad).rejects.toMatchObject({
      name: 'LegacyV1MigrationAbandonedError'
    })

    await loadStarted
    fence.abandon()
    releaseLoad()

    await rejection
    expect(connection.run).toHaveBeenCalledTimes(1)
    expect(connection.run).not.toHaveBeenCalledWith(
      'SET hnsw_enable_experimental_persistence = true;'
    )
  })

  it('never uses the network fallback during migration', async () => {
    mutableApp.isPackaged = false
    vi.spyOn(fs, 'existsSync').mockReturnValue(false)
    const connection = { run: vi.fn(async () => undefined as never) }
    const fence = new MigrationAbandonFence()

    await expect(loadLegacyVss(connection, '/tmp/legacy.duckdb', fence)).rejects.toMatchObject({
      name: 'LegacyVssUnavailableError'
    })
    expect(connection.run).not.toHaveBeenCalled()
  })
})
