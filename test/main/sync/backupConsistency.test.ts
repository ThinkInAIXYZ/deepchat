import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import fsModule from 'fs'
import { unzipSync } from 'fflate'
import Database from 'better-sqlite3-multiple-ciphers'
import { openSQLiteDatabase } from '@/data/databaseConnection'
import { withBackupReadLock } from '@/data/backupReadLock'

vi.mock('../../../src/main/sync/cloudStorageService', () => ({
  CloudStorageService: vi.fn(() => ({}))
}))

const AGENT_DB_ENTRY = 'database/agent.db'
const AGENT_DB_WAL_ENTRY = 'database/agent.db-wal'
const SEED_ROWS = 120
const ROW_PAYLOAD = 'payload-'.repeat(64)

const realFs = await vi.importActual<typeof import('fs')>('fs')
const path = await vi.importActual<typeof import('path')>('path')
const osActual = await vi.importActual<typeof import('os')>('os')
Object.assign(fsModule, realFs)
;(fsModule as unknown as { promises: unknown }).promises = (
  realFs as unknown as { promises: unknown }
).promises
const fs = realFs

const { app } = await import('electron')
const { SyncService } = await import('../../../src/main/sync')

let userDataDir: string
let syncDir: string
let dbPath: string
let writerDb: Database.Database | null = null
let sidecarConnections: Database.Database[] = []
let postCheckpointImages: Buffer[] = []
let getPathSpy: ReturnType<typeof vi.spyOn>

beforeEach(() => {
  userDataDir = fs.mkdtempSync(path.join(osActual.tmpdir(), 'deepchat-user-'))
  syncDir = fs.mkdtempSync(path.join(osActual.tmpdir(), 'deepchat-sync-'))
  dbPath = path.join(userDataDir, 'app_db', 'agent.db')
  postCheckpointImages = []
  getPathSpy = vi.spyOn(app, 'getPath').mockImplementation((type: string) => {
    if (type === 'userData') return userDataDir
    return osActual.tmpdir()
  })
  fs.mkdirSync(path.dirname(dbPath), { recursive: true })
  fs.writeFileSync(path.join(userDataDir, 'app-settings.json'), JSON.stringify({ theme: 'dark' }))
})

afterEach(() => {
  for (const connection of sidecarConnections) {
    try {
      connection.exec('COMMIT')
    } catch {}
    connection.close()
  }
  sidecarConnections = []
  writerDb?.close()
  writerDb = null
  getPathSpy.mockRestore()
  fs.rmSync(userDataDir, { recursive: true, force: true })
  fs.rmSync(syncDir, { recursive: true, force: true })
})

function buildService(
  password: string | undefined,
  options: { forceBusyCheckpoint?: boolean; sneakCommitAfterDrain?: boolean } = {}
): InstanceType<typeof SyncService> {
  const connection = openSQLiteDatabase(dbPath, password)
  writerDb = connection
  connection.exec('CREATE TABLE backup_probe (id INTEGER PRIMARY KEY, payload TEXT)')
  const insert = connection.prepare('INSERT INTO backup_probe (payload) VALUES (?)')
  connection.transaction(() => {
    for (let index = 0; index < SEED_ROWS; index++) insert.run(ROW_PAYLOAD)
  })()

  let sneaked = false
  const checkpointingHandle = {
    open: true,
    pragma: (source: string, pragmaOptions?: unknown) => {
      if (options.forceBusyCheckpoint && source.startsWith('wal_checkpoint')) {
        return [{ busy: 1, log: 1, checkpointed: 0 }]
      }
      const result = connection.pragma(source, pragmaOptions as never)
      if (source.startsWith('wal_checkpoint')) {
        const first = Array.isArray(result) ? result[0] : undefined
        const drained = first && first.busy === 0 && first.checkpointed === first.log
        if (options.sneakCommitAfterDrain && drained && !sneaked) {
          sneaked = true
          connection.prepare('UPDATE backup_probe SET payload = payload || payload').run()
        }
        postCheckpointImages.push(fs.readFileSync(dbPath))
      }
      return result
    }
  }

  return new SyncService(
    {
      getFolderPath: () => syncDir,
      getEnabled: () => true,
      getLastSyncTime: () => 0,
      setLastSyncTime: () => undefined
    } as never,
    {
      getDatabase: () => connection,
      getDatabasePassword: () => password,
      openDatabaseConnection: (target: string) => openSQLiteDatabase(target, password),
      withBackupReadLock: (work: () => Promise<unknown>) =>
        withBackupReadLock(checkpointingHandle, () => openSQLiteDatabase(dbPath, password), work)
    } as never,
    {
      get appSettingsTable() {
        return { hasConfigMigration: () => true, getAppSetting: () => undefined }
      }
    } as never,
    {} as never,
    vi.fn() as never
  )
}

function copiesInChunks(mutate: () => void) {
  const originalReadFile = fs.promises.readFile.bind(fs.promises)
  return vi.spyOn(fs.promises, 'readFile').mockImplementation((async (
    target: unknown,
    options?: unknown
  ) => {
    if (target !== dbPath) {
      return originalReadFile(target as never, options as never)
    }
    const handle = await fs.promises.open(dbPath, 'r')
    try {
      const { size } = await handle.stat()
      const chunks: Buffer[] = []
      let offset = 0
      let mutated = false
      while (offset < size) {
        const length = Math.min(8192, size - offset)
        const buffer = Buffer.alloc(length)
        const { bytesRead } = await handle.read(buffer, 0, length, offset)
        if (bytesRead === 0) break
        chunks.push(buffer.subarray(0, bytesRead))
        offset += bytesRead
        if (!mutated && offset >= size / 2) {
          mutate()
          mutated = true
        }
      }
      return Buffer.concat(chunks)
    } finally {
      await handle.close()
    }
  }) as never)
}

function writeDuringCopy() {
  const connection = writerDb as Database.Database
  const insert = connection.prepare('INSERT INTO backup_probe (payload) VALUES (?)')
  connection.transaction(() => {
    for (let index = 0; index < 1500; index++) insert.run(ROW_PAYLOAD)
  })()
  connection.pragma('wal_checkpoint(PASSIVE)')
}

describe('backup database image consistency', () => {
  it('keeps every committed row when another reader blocks the checkpoint', async () => {
    const service = buildService(undefined)
    const connection = writerDb as Database.Database
    connection.pragma('wal_checkpoint(PASSIVE)')

    const holder = openSQLiteDatabase(dbPath, undefined)
    sidecarConnections.push(holder)
    holder.exec('BEGIN')
    holder.prepare('SELECT count(*) AS count FROM backup_probe').get()
    const insert = connection.prepare('INSERT INTO backup_probe (payload) VALUES (?)')
    connection.transaction(() => {
      for (let index = 0; index < 40; index++) insert.run(ROW_PAYLOAD)
    })()

    const copySpy = copiesInChunks(writeDuringCopy)
    const backup = await service.startBackup()

    expect(backup).not.toBeNull()
    copySpy.mockRestore()
    expect(postCheckpointImages.length).toBeGreaterThan(1)

    const archive = fs.readFileSync(path.join(syncDir, (backup as { fileName: string }).fileName))
    const entries = unzipSync(new Uint8Array(archive)) as unknown as Record<string, Uint8Array>
    const walEntry = entries[AGENT_DB_WAL_ENTRY]
    expect(walEntry).toBeDefined()
    expect(walEntry.length).toBeGreaterThan(0)

    const restoredPath = path.join(userDataDir, 'restored-with-wal.db')
    fs.writeFileSync(restoredPath, Buffer.from(entries[AGENT_DB_ENTRY]))
    fs.writeFileSync(`${restoredPath}-wal`, Buffer.from(walEntry))
    const restored = new Database(restoredPath)
    try {
      expect(restored.pragma('integrity_check', { simple: true })).toBe('ok')
      const { count } = restored.prepare('SELECT count(*) AS count FROM backup_probe').get() as {
        count: number
      }
      expect(count).toBe(SEED_ROWS + 40 + 1500)
    } finally {
      restored.close()
    }
  })
})
