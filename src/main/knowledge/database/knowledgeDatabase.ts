import logger from '@shared/logger'
import fs from 'node:fs'
import path from 'node:path'

import type { DuckDBConnection, DuckDBInstance } from '@duckdb/node-api'
import { loadDuckDb } from '@/lib/loadDuckDb'
import type {
  KnowledgeIndexOptions,
  KnowledgeQueryOptions,
  KnowledgeVectorInsert,
  KnowledgeFileMessage,
  KnowledgeFileMetadata,
  KnowledgeChunkMessage,
  KnowledgeTaskStatus,
  QueryResult
} from '@shared/types/knowledge'
import type { KnowledgeDatabasePort } from '../ports'

import { nanoid } from 'nanoid'
import { app } from 'electron'

const runtimeBasePath = path
  .join(app.getAppPath(), 'runtime')
  .replace('app.asar', 'app.asar.unpacked')
const extensionDir = path.join(runtimeBasePath, 'duckdb', 'extensions')
const extensionSuffix = '.duckdb_extension'

const CURRENT_DB_VERSION = 1
const DB_VERSION_KEY = 'db_version'

interface DatabaseMigration {
  version: number
  description: string
  up: (database: KnowledgeDatabase) => Promise<void>
  down?: (database: KnowledgeDatabase) => Promise<void>
}

const MIGRATIONS: DatabaseMigration[] = [
  {
    version: 1,
    description: 'Initial database schema',
    up: async (_database: KnowledgeDatabase) => {
      logger.info('[DuckDB Migration] Applied initial schema (v1)')
    }
  }
]

export class KnowledgeDatabase implements KnowledgeDatabasePort {
  private dbInstance!: DuckDBInstance
  private connection!: DuckDBConnection

  private readonly dbPath: string

  private readonly vectorTable = 'vector'
  private readonly fileTable = 'file'
  private readonly chunkTable = 'chunk'
  private readonly metadataTable = 'metadata'

  constructor(dbPath: string) {
    this.dbPath = dbPath
  }

  async initialize(dimensions: number, opts?: KnowledgeIndexOptions): Promise<void> {
    const walPath = `${this.dbPath}.wal`
    let filesToRemoveOnFailure: string[] = []
    try {
      logger.info(`[DuckDB] Initializing DuckDB database at ${this.dbPath}`)
      if (fs.existsSync(this.dbPath)) {
        console.error(`[DuckDB] Database ${this.dbPath} already exists`)
        throw new Error('Database already exists, cannot initialize again.')
      }
      filesToRemoveOnFailure = [this.dbPath, walPath].filter((filePath) => !fs.existsSync(filePath))
      logger.info(`[DuckDB] connect to db`)
      await this.create()
      logger.info(`[DuckDB] load vss extension`)
      await this.installAndLoadExtension('vss', async () => {
        await this.safeRun(`SET hnsw_enable_experimental_persistence = true;`)
      })
      logger.info(`[DuckDB] create metadata table`)
      await this.initMetadataTable()
      logger.info(`[DuckDB] create file table`)
      await this.initFileTable()
      logger.info(`[DuckDB] create chunk table`)
      await this.initChunkTable()
      logger.info(`[DuckDB] create vector table`)
      await this.initVectorTable(dimensions)
      logger.info(`[DuckDB] create vector index`)
      await this.initTableIndex(opts)
      logger.info(`[DuckDB] set initial database version`)
      await this.setDatabaseVersion(CURRENT_DB_VERSION)
    } catch (error) {
      console.error('[DuckDB] initialization failed:', error)
      await this.close()
      for (const filePath of filesToRemoveOnFailure) {
        try {
          fs.rmSync(filePath, { force: true })
        } catch (cleanupError) {
          console.error(`[DuckDB] Failed to remove incomplete file ${filePath}:`, cleanupError)
        }
      }
      throw error
    }
  }

  async open(): Promise<void> {
    if (!fs.existsSync(this.dbPath)) {
      console.error(`[DuckDB] Database ${this.dbPath} does not exist`)
      throw new Error('Database does not exist, please initialize first.')
    }

    if (await this.hasWal()) {
      try {
        await this.repairIndex()
      } catch (error) {
        console.error('[DuckDB] Error opening database:', error)
        throw new Error('Failed to open database, please check the logs for details.')
      }
    }

    if (this.transactionQueue.length > 0) {
      this.transactionQueue = []
    }

    logger.info(`[DuckDB] connect to db`)
    await this.connect()
    logger.info(`[DuckDB] load vss extension`)
    await this.installAndLoadExtension('vss', async () => {
      await this.safeRun(`SET hnsw_enable_experimental_persistence = true;`)
    })
    logger.info(`[DuckDB] check and run database migrations`)
    await this.runMigrations()
    logger.info(`[DuckDB] clear dirty data`)
    await this.clearDirtyData()
    logger.info(`[DuckDB] paused all running tasks`)
    await this.pauseAllRunningTasks()
  }

  async close(): Promise<void> {
    try {
      if (this.isProcessingTransaction && this.currentTransactionPromise) {
        try {
          await this.currentTransactionPromise
        } catch (error) {
          console.warn('[DuckDB] Error waiting for transaction to complete during close:', error)
        }
      }

      if (this.transactionQueue.length > 0) {
        const remainingOperations = [...this.transactionQueue]
        this.transactionQueue = []
        const error = new Error('Database is closing, operations cancelled')
        for (const { reject } of remainingOperations) {
          reject(error)
        }
      }

      if (this.connection) {
        this.connection.closeSync()
      }
      if (this.dbInstance) {
        this.dbInstance.closeSync()
      }
      logger.info('[DuckDB] DuckDB connection closed')
    } catch (err) {
      console.error('[DuckDB] close error', err)
    }
  }

  async destroy(): Promise<void> {
    await this.close()
    try {
      if (fs.existsSync(this.dbPath)) {
        fs.rmSync(this.dbPath, { recursive: true })
      }
      if (fs.existsSync(this.dbPath + '.wal')) {
        fs.rmSync(this.dbPath + '.wal', { recursive: true })
      }
      logger.info(`[DuckDB] Database at ${this.dbPath} destroyed.`)
    } catch (err) {
      console.error(`[DuckDB] Error destroying database at ${this.dbPath}:`, err)
    }
  }

  async insertFile(file: KnowledgeFileMessage): Promise<void> {
    const sql = `
        INSERT INTO ${this.fileTable} (id, name, path, mime_type, status, uploaded_at, metadata)
        VALUES (?, ?, ?, ?, ?, ?, ?);
      `
    await this.executeInTransaction(async () => {
      await this.safeRun(sql, [
        file.id,
        file.name,
        file.path,
        file.mimeType,
        file.status,
        String(file.uploadedAt),
        JSON.stringify(file.metadata)
      ])
    })
  }

  async updateFile(file: KnowledgeFileMessage): Promise<void> {
    const sql = `
        UPDATE ${this.fileTable}
        SET name = ?, path = ?, mime_type = ?, status = ?, uploaded_at = ?, metadata = ?
        WHERE id = ?;
      `
    await this.executeInTransaction(async () => {
      await this.safeRun(sql, [
        file.name,
        file.path,
        file.mimeType,
        file.status,
        String(file.uploadedAt),
        JSON.stringify(file.metadata),
        file.id
      ])
    })
  }

  async queryFile(id: string): Promise<KnowledgeFileMessage | null> {
    const sql = `SELECT * FROM ${this.fileTable} WHERE id = ?;`
    try {
      const reader = await this.connection.runAndReadAll(sql, [id])
      const rows = reader.getRowObjectsJson()
      if (rows.length === 0) return null
      const row = rows[0]
      return this.toKnowledgeFileMessage(row)
    } catch (err) {
      console.error('[DuckDB] queryFile error', sql, id, err)
      throw err
    }
  }

  async queryFiles(where: Partial<KnowledgeFileMessage>): Promise<KnowledgeFileMessage[]> {
    const camelToSnake = (key: string) =>
      key.replace(/[A-Z]/g, (letter) => `_${letter.toLowerCase()}`)

    const entries = Object.entries(where).filter(([, value]) => value !== undefined)

    let sql = `SELECT * FROM ${this.fileTable}`
    const params: any[] = []

    if (entries.length > 0) {
      const conditions = entries.map(([key]) => `${camelToSnake(key)} = ?`).join(' AND ')
      sql += ` WHERE ${conditions}`
      params.push(...entries.map(([, value]) => value))
    }

    sql += ` ORDER BY uploaded_at DESC;`

    try {
      const reader = await this.connection.runAndReadAll(sql, params)
      const rows = reader.getRowObjectsJson()
      return rows.map((row) => this.toKnowledgeFileMessage(row))
    } catch (err) {
      console.error('[DuckDB] queryFiles error', sql, params, err)
      throw err
    }
  }

  async listFiles(): Promise<KnowledgeFileMessage[]> {
    const sql = `SELECT * FROM ${this.fileTable} ORDER BY uploaded_at DESC;`
    try {
      const reader = await this.connection.runAndReadAll(sql)
      const rows = reader.getRowObjectsJson()
      return rows.map((row) => this.toKnowledgeFileMessage(row))
    } catch (err) {
      console.error('[DuckDB] listFiles error', sql, err)
      throw err
    }
  }

  async deleteFile(id: string): Promise<void> {
    await this.executeInTransaction(async () => {
      await this.safeRun(`DELETE FROM ${this.chunkTable} WHERE file_id = ?;`, [id])
      await this.safeRun(`DELETE FROM ${this.vectorTable} WHERE file_id = ?;`, [id])
      await this.safeRun(`DELETE FROM ${this.fileTable} WHERE id = ?;`, [id])
    })
  }

  async insertChunks(chunks: KnowledgeChunkMessage[]): Promise<void> {
    if (!chunks.length) return
    const valuesSql = chunks.map(() => '(?, ?, ?, ?, ?, ?)').join(', ')
    const sql = `INSERT INTO ${this.chunkTable} (id, file_id, chunk_index, content, status, error) VALUES ${valuesSql};`
    const params: any[] = []
    for (const chunk of chunks) {
      params.push(
        chunk.id,
        chunk.fileId,
        chunk.chunkIndex,
        chunk.content,
        chunk.status,
        chunk.error ?? ''
      )
    }
    await this.executeInTransaction(async () => {
      await this.safeRun(sql, params)
    })
  }

  async updateChunkStatus(
    chunkId: string,
    status: KnowledgeTaskStatus,
    error?: string
  ): Promise<void> {
    await this.executeInTransaction(async () => {
      await this.safeRun(`UPDATE ${this.chunkTable} SET status = ?, error = ? WHERE id = ?;`, [
        status,
        error ?? '',
        chunkId
      ])
    })
  }

  async queryChunks(where: Partial<KnowledgeChunkMessage>): Promise<KnowledgeChunkMessage[]> {
    const camelToSnake = (key: string) =>
      key.replace(/[A-Z]/g, (letter) => `_${letter.toLowerCase()}`)

    const entries = Object.entries(where).filter(([, value]) => value !== undefined)

    let sql = `SELECT * FROM ${this.chunkTable}`
    const params: any[] = []

    if (entries.length > 0) {
      const conditions = entries.map(([key]) => `${camelToSnake(key)} = ?`).join(' AND ')
      sql += ` WHERE ${conditions}`
      params.push(...entries.map(([, value]) => value))
    }

    try {
      const reader = await this.connection.runAndReadAll(sql, params)
      const rows = reader.getRowObjectsJson()
      return rows.map((row) => this.toKnowledgeChunkMessage(row))
    } catch (err) {
      console.error('[DuckDB] queryChunks error', sql, params, err)
      throw err
    }
  }

  async deleteChunksByFile(fileId: string): Promise<void> {
    await this.executeInTransaction(async () => {
      await this.safeRun(`DELETE FROM ${this.chunkTable} WHERE file_id = ?;`, [fileId])
    })
  }

  async insertVector(opts: KnowledgeVectorInsert): Promise<void> {
    const { arrayValue } = await loadDuckDb()
    const file = await this.queryFile(opts.fileId)
    if (!file) {
      throw new Error(`File with ID ${opts.fileId} does not exist`)
    }
    const vec = arrayValue(Array.from(opts.vector))
    await this.executeInTransaction(async () => {
      await this.safeRun(
        `INSERT INTO ${this.vectorTable} (id, embedding, file_id, chunk_id)
         VALUES (?, ?::FLOAT[], ?, ?);`,
        [nanoid(), vec, opts.fileId, opts.chunkId]
      )
    })
  }

  async insertVectors(records: KnowledgeVectorInsert[]): Promise<void> {
    if (!records.length) return
    const { arrayValue } = await loadDuckDb()
    const valuesSql = records.map(() => '(?, ?::FLOAT[], ?, ?)').join(', ')
    const sql = `INSERT INTO ${this.vectorTable} (id, embedding, file_id, chunk_id) VALUES ${valuesSql};`
    const params: any[] = []
    for (const r of records) {
      params.push(nanoid())
      params.push(arrayValue(Array.from(r.vector)))
      params.push(r.fileId)
      params.push(r.chunkId)
    }
    await this.executeInTransaction(async () => {
      await this.safeRun(sql, params)
    })
  }

  async similarityQuery(vector: number[], options: KnowledgeQueryOptions): Promise<QueryResult[]> {
    const { arrayValue } = await loadDuckDb()
    const k = options.topK
    const fn =
      options.metric === 'ip'
        ? 'array_negative_inner_product'
        : options.metric === 'cosine'
          ? 'array_cosine_distance'
          : 'array_distance'
    const sql = `
      SELECT t.id as id, ${fn}(embedding, ?) AS distance, t1.content as content, t2.name as name, t2.path as path
      FROM ${this.vectorTable} t
      LEFT JOIN ${this.chunkTable} t1 ON t1.id = t.chunk_id
      LEFT JOIN ${this.fileTable} t2 ON t2.id = t.file_id
      ORDER BY distance
      LIMIT ?;
    `
    const embParam = arrayValue(Array.from(vector))
    const paramsArr: any[] = [embParam]
    if (options.threshold != null) {
      paramsArr.push(options.threshold)
    }
    paramsArr.push(k)
    try {
      const reader = await this.connection.runAndReadAll(sql, paramsArr)
      const rows = reader.getRowObjectsJson()
      return rows.map((r: any) => ({
        id: r.id,
        distance: r.distance,
        metadata: {
          from: r.name,
          filePath: r.path,
          content: r.content
        }
      }))
    } catch (err) {
      console.error('[DuckDB] similarityQuery error', sql, paramsArr, err)
      throw err
    }
  }

  async deleteVectorsByFile(fileId: string): Promise<void> {
    await this.executeInTransaction(async () => {
      await this.safeRun(`DELETE FROM ${this.vectorTable} WHERE file_id = ?;`, [fileId])
    })
  }

  private parseFileMetadata(raw: unknown): KnowledgeFileMetadata {
    const fallback: KnowledgeFileMetadata = { size: 0, totalChunks: 0 }
    let parsed: unknown = raw

    if (typeof raw === 'string') {
      if (!raw.trim()) {
        return fallback
      }
      try {
        parsed = JSON.parse(raw)
      } catch (err) {
        console.warn('[DuckDB] failed to parse file metadata JSON, using fallback', err)
        return fallback
      }
    }

    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      return fallback
    }

    const record = parsed as Record<string, unknown>
    return {
      ...record,
      size: typeof record.size === 'number' && Number.isFinite(record.size) ? record.size : 0,
      totalChunks:
        typeof record.totalChunks === 'number' && Number.isFinite(record.totalChunks)
          ? record.totalChunks
          : 0
    } as KnowledgeFileMetadata
  }

  private toKnowledgeFileMessage(o: any): KnowledgeFileMessage {
    return {
      id: o.id,
      name: o.name,
      path: o.path,
      mimeType: o.mime_type,
      status: o.status,
      uploadedAt: Number(o.uploaded_at),
      metadata: this.parseFileMetadata(o.metadata)
    }
  }

  private toKnowledgeChunkMessage(o: any): KnowledgeChunkMessage {
    return {
      id: o.id,
      fileId: o.file_id,
      chunkIndex: o.chunk_index,
      content: o.content,
      status: o.status,
      error: o.error
    }
  }

  private transactionQueue: Array<{
    operation: () => Promise<any>
    resolve: (value: any) => void
    reject: (error: any) => void
    timestamp: number
  }> = []

  private isProcessingTransaction = false
  private currentTransactionPromise: Promise<void> | null = null
  private readonly TRANSACTION_TIMEOUT = 30000

  private async executeInTransaction<T>(operation: () => Promise<T>): Promise<T> {
    return new Promise((resolve, reject) => {
      this.transactionQueue.push({
        operation,
        resolve,
        reject,
        timestamp: Date.now()
      })

      if (!this.isProcessingTransaction) {
        this.processTransactionQueue()
      }
    })
  }

  private async processTransactionQueue(): Promise<void> {
    if (this.isProcessingTransaction || this.transactionQueue.length === 0) {
      return
    }

    this.isProcessingTransaction = true

    this.currentTransactionPromise = (async () => {
      try {
        await this.safeRun('BEGIN TRANSACTION;')

        const operations = [...this.transactionQueue]
        this.transactionQueue = []

        const now = Date.now()
        const timeoutOps = operations.filter((op) => now - op.timestamp > this.TRANSACTION_TIMEOUT)

        if (timeoutOps.length > 0) {
          console.warn(`[DuckDB] Found ${timeoutOps.length} timeout operations, rejecting them`)
          const timeoutError = new Error('Transaction operation timeout')
          for (const { reject } of timeoutOps) {
            reject(timeoutError)
          }
        }

        const validOperations = operations.filter(
          (op) => now - op.timestamp <= this.TRANSACTION_TIMEOUT
        )

        if (validOperations.length === 0) {
          return
        }

        const results: any[] = []
        let hasError = false
        let errorToThrow: any = null

        for (const { operation, resolve, reject } of validOperations) {
          try {
            const result = await operation()
            results.push({ success: true, result, resolve, reject })
          } catch (error) {
            results.push({ success: false, error, resolve, reject })
            hasError = true
            if (!errorToThrow) {
              errorToThrow = error
            }
          }
        }

        if (hasError) {
          await this.safeRun('ROLLBACK;')

          for (const { success, error, reject } of results) {
            if (success) {
              reject(errorToThrow)
            } else {
              reject(error)
            }
          }
        } else {
          await this.safeRun('COMMIT;')

          for (const { result, resolve } of results) {
            resolve(result)
          }
        }
      } catch (error) {
        console.error('[DuckDB] Transaction processing error:', error)

        try {
          await this.safeRun('ROLLBACK;')
        } catch (rollbackError) {
          console.error('[DuckDB] Rollback error:', rollbackError)
        }

        for (const { reject } of this.transactionQueue) {
          reject(error)
        }
        this.transactionQueue = []
      } finally {
        this.isProcessingTransaction = false
        this.currentTransactionPromise = null

        if (this.transactionQueue.length > 0) {
          setImmediate(() => this.processTransactionQueue())
        }
      }
    })()

    await this.currentTransactionPromise
  }

  private async safeRun(sql: string, params?: any[]): Promise<any> {
    try {
      if (!this.connection) await this.create()
      if (params) {
        return await this.connection.run(sql, params)
      } else {
        return await this.connection.run(sql)
      }
    } catch (err) {
      console.error('[DuckDB] sql error', sql, params, err)
      throw err
    }
  }

  async pauseAllRunningTasks(): Promise<void> {
    await this.executeInTransaction(async () => {
      await this.safeRun(
        `UPDATE ${this.chunkTable} SET status = 'paused' WHERE status = 'processing';`
      )
    })
    await this.executeInTransaction(async () => {
      await this.safeRun(
        `UPDATE ${this.fileTable} SET status = 'paused' WHERE status = 'processing';`
      )
    })
  }

  async resumeAllPausedTasks(): Promise<void> {
    await this.executeInTransaction(async () => {
      await this.safeRun(
        `UPDATE ${this.chunkTable} SET status = 'processing' WHERE status = 'paused';`
      )
    })
    await this.executeInTransaction(async () => {
      await this.safeRun(
        `UPDATE ${this.fileTable} SET status = 'processing' WHERE status = 'paused';`
      )
    })
  }

  private async create() {
    const { DuckDBInstance } = await loadDuckDb()
    this.dbInstance = await DuckDBInstance.create(this.dbPath)
    this.connection = await this.dbInstance.connect()
    logger.info(`[DuckDB] Connected to DuckDB at ${this.dbPath}`)
  }

  private async connect() {
    const { DuckDBInstance } = await loadDuckDb()
    this.dbInstance = await DuckDBInstance.create(this.dbPath)
    this.connection = await this.dbInstance.connect()
    logger.info(`[DuckDB] Connected to DuckDB at ${this.dbPath}`)
  }

  private async repairIndex(): Promise<void> {
    const { DuckDBInstance } = await loadDuckDb()
    const ins = await DuckDBInstance.create(':memory:')
    const conn = await ins.connect()

    const extensionPath = path.join(extensionDir, `vss${extensionSuffix}`)
    if (fs.existsSync(extensionPath)) {
      const escapedPath = extensionPath.replace(/\\/g, '\\\\')
      logger.info(`[DuckDB] LOAD VSS extension from ${escapedPath}`)
      await conn.run(`LOAD '${escapedPath}';`)
    } else {
      logger.info('[DuckDB] LOAD VSS extension online')
      await conn.run(`INSTALL vss;`)
      await conn.run(`LOAD vss;`)
    }
    await conn.run(`SET hnsw_enable_experimental_persistence = true;`)

    await conn.run(`ATTACH DATABASE '${this.dbPath}' AS db;`)

    conn.closeSync()
    ins.closeSync()
  }

  private async installAndLoadExtension(
    name: string,
    afterRun?: () => Promise<void>
  ): Promise<void> {
    const extensionPath = path.join(extensionDir, `${name}${extensionSuffix}`)
    if (fs.existsSync(extensionPath)) {
      const escapedPath = extensionPath.replace(/\\/g, '\\\\')
      logger.info(`[DuckDB] LOAD ${name} extension from ${escapedPath}`)
      await this.safeRun(`LOAD '${escapedPath}';`)
    } else {
      logger.info(`[DuckDB] LOAD ${name} extension online`)
      await this.safeRun(`INSTALL ${name};`)
      await this.safeRun(`LOAD ${name};`)
    }
    if (afterRun instanceof Function) await afterRun()
  }

  private async initFileTable(): Promise<void> {
    await this.safeRun(
      `CREATE TABLE IF NOT EXISTS ${this.fileTable} (
        id VARCHAR PRIMARY KEY,
        name VARCHAR,
        path VARCHAR,
        mime_type VARCHAR,
        status VARCHAR,
        uploaded_at BIGINT,
        metadata JSON
      );`
    )
  }

  private async initChunkTable(): Promise<void> {
    await this.safeRun(
      `CREATE TABLE IF NOT EXISTS ${this.chunkTable} (
        id VARCHAR PRIMARY KEY,
        file_id VARCHAR,
        content TEXT,
        status VARCHAR,
        chunk_index INTEGER,
        error VARCHAR
      );`
    )
  }

  private async initVectorTable(dimensions: number): Promise<void> {
    await this.safeRun(
      `CREATE TABLE IF NOT EXISTS ${this.vectorTable} (
         id VARCHAR PRIMARY KEY,
         embedding FLOAT[${dimensions}],
         file_id VARCHAR,
         chunk_id VARCHAR
       );`
    )
  }

  private async initTableIndex(opts?: KnowledgeIndexOptions): Promise<void> {
    await this.safeRun(
      `CREATE INDEX IF NOT EXISTS idx_${this.fileTable}_file_id ON ${this.fileTable} (id);`
    )
    await this.safeRun(
      `CREATE INDEX IF NOT EXISTS idx_${this.fileTable}_file_status ON ${this.fileTable} (status);`
    )
    await this.safeRun(
      `CREATE INDEX IF NOT EXISTS idx_${this.fileTable}_file_path ON ${this.fileTable} (path);`
    )
    await this.safeRun(
      `CREATE INDEX IF NOT EXISTS idx_${this.chunkTable}_chunk_id ON ${this.chunkTable} (id);`
    )
    await this.safeRun(
      `CREATE INDEX IF NOT EXISTS idx_${this.chunkTable}_file_id ON ${this.chunkTable} (file_id);`
    )
    await this.safeRun(
      `CREATE INDEX IF NOT EXISTS idx_${this.chunkTable}_status ON ${this.chunkTable} (status);`
    )
    const metric = opts?.metric || 'cosine'
    const M = opts?.M || 16
    const efConstruction = opts?.efConstruction || 200
    const sql = `CREATE INDEX IF NOT EXISTS idx_${this.vectorTable}_emb
     ON ${this.vectorTable}
     USING HNSW (embedding)
     WITH (
       metric='${metric}',
       M=${M},
       ef_construction=${efConstruction}
     );`
    await this.safeRun(sql)
    await this.safeRun(
      `CREATE INDEX IF NOT EXISTS idx_${this.vectorTable}_file_id ON ${this.vectorTable} (file_id);`
    )
    await this.safeRun(
      `CREATE INDEX IF NOT EXISTS idx_${this.vectorTable}_chunk_id ON ${this.vectorTable} (chunk_id);`
    )
  }

  private async clearDirtyData(): Promise<void> {
    await this.safeRun(`
      DELETE FROM ${this.vectorTable}
      WHERE file_id NOT IN (SELECT id FROM ${this.fileTable});
    `)

    await this.safeRun(`
      DELETE FROM ${this.chunkTable}
      WHERE file_id NOT IN (SELECT id FROM ${this.fileTable});
    `)
  }

  private async hasWal(): Promise<boolean> {
    const walPath = this.dbPath + '.wal'
    return fs.existsSync(walPath)
  }

  private async initMetadataTable(): Promise<void> {
    await this.safeRun(
      `CREATE TABLE IF NOT EXISTS ${this.metadataTable} (
        key VARCHAR PRIMARY KEY,
        value VARCHAR
      );`
    )
  }

  private async runMigrations(): Promise<void> {
    await this.initMetadataTable()

    const currentVersion = await this.getDatabaseVersion()
    logger.info(`[DuckDB] Current database version: ${currentVersion}`)
    logger.info(`[DuckDB] Target database version: ${CURRENT_DB_VERSION}`)

    if (currentVersion === CURRENT_DB_VERSION) {
      logger.info('[DuckDB] Database is up to date, no migrations needed')
      return
    }

    if (currentVersion > CURRENT_DB_VERSION) {
      console.warn(
        `[DuckDB] Database version (${currentVersion}) is newer than supported version (${CURRENT_DB_VERSION})`
      )
      return
    }

    const migrationsToRun = MIGRATIONS.filter(
      (m) => m.version > currentVersion && m.version <= CURRENT_DB_VERSION
    )

    if (migrationsToRun.length === 0) {
      logger.info('[DuckDB] No migrations found to run')
      return
    }

    logger.info(`[DuckDB] Running ${migrationsToRun.length} migrations...`)

    migrationsToRun.sort((a, b) => a.version - b.version)

    for (const migration of migrationsToRun) {
      logger.info(`[DuckDB] Running migration v${migration.version}: ${migration.description}`)

      try {
        await this.executeInTransaction(async () => {
          await migration.up(this)
        })
        await this.setDatabaseVersion(migration.version)

        logger.info(`[DuckDB] Migration v${migration.version} completed successfully`)
      } catch (error) {
        console.error(`[DuckDB] Migration v${migration.version} failed:`, error)
        throw new Error(`Database migration v${migration.version} failed: ${error}`)
      }
    }

    logger.info(
      `[DuckDB] All migrations completed successfully. Database updated to version ${CURRENT_DB_VERSION}`
    )
  }

  async getDatabaseMetadata(): Promise<Record<string, any>> {
    try {
      const sql = `SELECT key, value FROM ${this.metadataTable};`
      const reader = await this.connection.runAndReadAll(sql)
      const rows = reader.getRowObjectsJson()

      const metadata: Record<string, any> = {}
      for (const row of rows) {
        const key = typeof row.key === 'string' ? row.key : String(row.key)
        metadata[key] = row.value
      }
      return metadata
    } catch (error) {
      console.error('[DuckDB] Error getting database metadata:', error)
      return {}
    }
  }

  async setDatabaseMetadata(key: string, value: string): Promise<void> {
    const sql = `
      INSERT OR REPLACE INTO ${this.metadataTable} (key, value)
      VALUES (?, ?);
    `
    await this.executeInTransaction(async () => {
      await this.safeRun(sql, [key, value])
    })
  }
  private async getDatabaseVersion(): Promise<number> {
    try {
      const metadata = await this.getDatabaseMetadata()
      const version = metadata[DB_VERSION_KEY]
      return version ? parseInt(typeof version === 'string' ? version : String(version), 10) : 0
    } catch (error) {
      console.warn('[DuckDB] Cannot get database version, assuming version 0:', error)
      return 0
    }
  }

  private async setDatabaseVersion(version: number): Promise<void> {
    await this.setDatabaseMetadata(DB_VERSION_KEY, String(version))
  }
}
