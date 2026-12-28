import { mkdtemp, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import fs from 'node:fs'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { KnowledgeService } from '@/knowledge'
import { KnowledgeDatabase } from '@/knowledge/database/knowledgeDatabase'
import { loadDuckDb } from '@/lib/loadDuckDb'
import type { BuiltinKnowledgeConfig } from '@shared/types/knowledge'

vi.mock('@/lib/loadDuckDb', () => ({
  loadDuckDb: vi.fn()
}))

describe('KnowledgeDatabase initialization', () => {
  let storageRoot: string | undefined

  function createService() {
    const config: BuiltinKnowledgeConfig = {
      id: 'knowledge-1',
      description: 'Notes',
      embedding: { providerId: 'provider-1', modelId: 'embedding-1' },
      dimensions: 2,
      normalized: false,
      fragmentsNumber: 5,
      enabled: true
    }
    const service = new KnowledgeService({
      config: {
        getKnowledgeConfigs: vi.fn(() => [config]),
        diffKnowledgeConfigs: vi.fn(),
        setKnowledgeConfigs: vi.fn()
      } as never,
      storageRoot: storageRoot!,
      files: {} as never,
      dialog: {} as never,
      embeddings: {} as never,
      events: { publishFileUpdated: vi.fn(), publishFileProgress: vi.fn() }
    })
    return { service, config }
  }

  afterEach(async () => {
    vi.restoreAllMocks()
    vi.mocked(loadDuckDb).mockReset()
    if (storageRoot) await rm(storageRoot, { recursive: true, force: true })
    storageRoot = undefined
  })

  it('propagates a DuckDB load failure', async () => {
    storageRoot = await mkdtemp(path.join(os.tmpdir(), 'deepchat-knowledge-init-'))
    const failure = new Error('DuckDB load failed')
    vi.mocked(loadDuckDb).mockRejectedValue(failure)
    const { service, config } = createService()

    await expect(service.create(config)).rejects.toBe(failure)
  })

  async function useRealFileSystem() {
    const actualFs = await vi.importActual<typeof import('node:fs')>('node:fs')
    vi.spyOn(fs, 'existsSync').mockImplementation(actualFs.existsSync)
    vi.spyOn(fs, 'writeFileSync').mockImplementation(actualFs.writeFileSync)
    vi.spyOn(fs, 'readFileSync').mockImplementation(actualFs.readFileSync)
    vi.spyOn(fs, 'mkdirSync').mockImplementation(actualFs.mkdirSync)
    vi.spyOn(fs, 'rmSync').mockImplementation(actualFs.rmSync)
  }

  it('removes partially written database files after initialization fails so retry re-initializes', async () => {
    await useRealFileSystem()
    storageRoot = await mkdtemp(path.join(os.tmpdir(), 'deepchat-knowledge-init-'))
    const failure = new Error('VSS extension load failed')
    const run = vi.fn(async (sql: string) => {
      if (/^(LOAD|INSTALL)\b/i.test(sql.trim())) throw failure
    })
    const closeSync = vi.fn()
    const instanceCloseSync = vi.fn()
    const create = vi.fn(async (dbPath: string) => {
      fs.writeFileSync(dbPath, 'partial-database')
      fs.writeFileSync(`${dbPath}.wal`, 'partial-wal')
      return {
        connect: vi.fn(async () => ({ run, closeSync })),
        closeSync: instanceCloseSync
      }
    })
    vi.mocked(loadDuckDb).mockResolvedValue({ DuckDBInstance: { create } } as never)
    const { service, config } = createService()
    const dbPath = path.join(storageRoot, 'KnowledgeBase', config.id)

    await expect(service.create(config)).rejects.toBe(failure)
    expect(closeSync).toHaveBeenCalledTimes(1)
    expect(instanceCloseSync).toHaveBeenCalledTimes(1)
    expect(fs.existsSync(dbPath)).toBe(false)
    expect(fs.existsSync(`${dbPath}.wal`)).toBe(false)

    run.mockImplementation(async () => undefined)
    await expect(service.create(config)).resolves.toBeUndefined()
    expect(create).toHaveBeenCalledTimes(2)
    expect(fs.existsSync(dbPath)).toBe(true)
  })

  it('does not delete a pre-existing database when initialize is called on an existing path', async () => {
    await useRealFileSystem()
    storageRoot = await mkdtemp(path.join(os.tmpdir(), 'deepchat-knowledge-init-'))
    const dbPath = path.join(storageRoot, 'existing.duckdb')
    fs.writeFileSync(dbPath, 'existing-database')
    const database = new KnowledgeDatabase(dbPath)

    await expect(database.initialize(2)).rejects.toThrow('Database already exists')
    expect(fs.readFileSync(dbPath, 'utf8')).toBe('existing-database')
  })

  it('preserves a pre-existing WAL when DuckDB fails to load', async () => {
    await useRealFileSystem()
    storageRoot = await mkdtemp(path.join(os.tmpdir(), 'deepchat-knowledge-init-'))
    const failure = new Error('DuckDB load failed')
    vi.mocked(loadDuckDb).mockRejectedValue(failure)
    const { service, config } = createService()
    const dbPath = path.join(storageRoot, 'KnowledgeBase', config.id)
    fs.writeFileSync(`${dbPath}.wal`, 'pre-existing-wal')

    await expect(service.create(config)).rejects.toBe(failure)
    expect(loadDuckDb).toHaveBeenCalledTimes(1)
    expect(fs.readFileSync(`${dbPath}.wal`, 'utf8')).toBe('pre-existing-wal')
    expect(fs.existsSync(dbPath)).toBe(false)
  })

  it('retries initialization with an orphan WAL without deleting it on failure', async () => {
    await useRealFileSystem()
    storageRoot = await mkdtemp(path.join(os.tmpdir(), 'deepchat-knowledge-init-'))
    const failure = new Error('DuckDB load failed')
    const create = vi.fn(async (dbPath: string) => {
      fs.writeFileSync(dbPath, 'initialized-database')
      return {
        connect: vi.fn(async () => ({ run: vi.fn(async () => undefined), closeSync: vi.fn() })),
        closeSync: vi.fn()
      }
    })
    vi.mocked(loadDuckDb)
      .mockRejectedValueOnce(failure)
      .mockResolvedValue({
        DuckDBInstance: { create }
      } as never)
    const { service, config } = createService()
    const dbPath = path.join(storageRoot, 'KnowledgeBase', config.id)
    fs.writeFileSync(`${dbPath}.wal`, 'orphan-wal')

    await expect(service.create(config)).rejects.toBe(failure)
    expect(loadDuckDb).toHaveBeenCalledTimes(1)
    expect(create).not.toHaveBeenCalled()
    expect(fs.readFileSync(`${dbPath}.wal`, 'utf8')).toBe('orphan-wal')

    await expect(service.create(config)).resolves.toBeUndefined()
    expect(loadDuckDb).toHaveBeenCalledTimes(2)
    expect(create).toHaveBeenCalledTimes(1)
    expect(fs.existsSync(dbPath)).toBe(true)
    expect(fs.readFileSync(`${dbPath}.wal`, 'utf8')).toBe('orphan-wal')
  })
})

describe('KnowledgeDatabase file metadata parsing', () => {
  function createDatabaseWithRows(rows: Array<Record<string, unknown>>) {
    const database = new KnowledgeDatabase('/tmp/mock-knowledge.duckdb')
    const runAndReadAll = vi.fn(async () => ({
      getRowObjectsJson: () => rows
    }))
    ;(database as unknown as { connection: { runAndReadAll: typeof runAndReadAll } }).connection = {
      runAndReadAll
    }
    return { database, runAndReadAll }
  }

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('listFiles returns all files when a row has corrupt or empty metadata JSON', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const { database } = createDatabaseWithRows([
      {
        id: 'file-corrupt',
        name: 'broken.txt',
        path: '/tmp/broken.txt',
        mime_type: 'text/plain',
        status: 'completed',
        uploaded_at: '1700000000000',
        metadata: '{corrupt-json'
      },
      {
        id: 'file-empty',
        name: 'empty.txt',
        path: '/tmp/empty.txt',
        mime_type: 'text/plain',
        status: 'completed',
        uploaded_at: '1700000000001',
        metadata: ''
      },
      {
        id: 'file-valid',
        name: 'good.txt',
        path: '/tmp/good.txt',
        mime_type: 'text/plain',
        status: 'completed',
        uploaded_at: '1700000000002',
        metadata: JSON.stringify({ size: 256, totalChunks: 4, errorReason: 'none' })
      }
    ])

    const files = await database.listFiles()

    expect(files).toHaveLength(3)
    expect(files[0].metadata).toEqual({ size: 0, totalChunks: 0 })
    expect(files[1].metadata).toEqual({ size: 0, totalChunks: 0 })
    expect(files[2].metadata).toEqual({ size: 256, totalChunks: 4, errorReason: 'none' })
    expect(warnSpy).toHaveBeenCalledTimes(1)
  })

  it('queryFiles and queryFile fall back safely for corrupt, null, or non-object metadata', async () => {
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    const { database } = createDatabaseWithRows([
      {
        id: 'file-null-json',
        name: 'null.txt',
        path: '/tmp/null.txt',
        mime_type: 'text/plain',
        status: 'error',
        uploaded_at: '1700000000003',
        metadata: 'null'
      },
      {
        id: 'file-array-json',
        name: 'array.txt',
        path: '/tmp/array.txt',
        mime_type: 'text/plain',
        status: 'error',
        uploaded_at: '1700000000004',
        metadata: '[]'
      },
      {
        id: 'file-null',
        name: 'missing.txt',
        path: '/tmp/missing.txt',
        mime_type: 'text/plain',
        status: 'error',
        uploaded_at: '1700000000005',
        metadata: null
      }
    ])

    const queried = await database.queryFiles({ status: 'error' })
    expect(queried.map((f) => f.metadata)).toEqual([
      { size: 0, totalChunks: 0 },
      { size: 0, totalChunks: 0 },
      { size: 0, totalChunks: 0 }
    ])

    const single = await database.queryFile('file-null-json')
    expect(single?.metadata).toEqual({ size: 0, totalChunks: 0 })
  })
})
