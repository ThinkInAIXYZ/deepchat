import fs from 'node:fs'
import path from 'node:path'
import Database from '@/data/sqlite'
import { callStorageProxyAsync } from '@/data/storageProxyDatabase'
import type {
  KnowledgeChunkMessage,
  KnowledgeFileMessage,
  KnowledgeIndexOptions,
  KnowledgeQueryOptions,
  KnowledgeTaskStatus,
  KnowledgeVectorInsert,
  QueryResult
} from '@shared/types/knowledge'
import type { KnowledgeDatabasePort } from '../ports'

function encodeF32Blob(values: readonly number[]): Buffer {
  const buf = Buffer.allocUnsafe(values.length * 4)
  for (let i = 0; i < values.length; i += 1) {
    buf.writeFloatLE(values[i], i * 4)
  }
  return buf
}

function decodeF32Blob(buf: Buffer): Float32Array {
  const count = Math.floor(buf.byteLength / 4)
  const out = new Float32Array(count)
  for (let i = 0; i < count; i += 1) {
    out[i] = buf.readFloatLE(i * 4)
  }
  return out
}

function exactDistance(
  a: readonly number[],
  b: Float32Array,
  metric: 'cosine' | 'l2' | 'ip'
): number {
  const n = Math.min(a.length, b.length)
  if (n === 0) return 1
  if (metric === 'l2') {
    let sum = 0
    for (let i = 0; i < n; i += 1) {
      const d = a[i] - b[i]
      sum += d * d
    }
    return Math.sqrt(sum)
  }
  if (metric === 'ip') {
    let dot = 0
    for (let i = 0; i < n; i += 1) {
      dot += a[i] * b[i]
    }
    return -dot
  }
  let dot = 0
  let na = 0
  let nb = 0
  for (let i = 0; i < n; i += 1) {
    const av = a[i]
    const bv = b[i]
    dot += av * bv
    na += av * av
    nb += bv * bv
  }
  const denom = Math.sqrt(na * nb)
  const sim = denom > 0 ? Math.max(-1, Math.min(1, dot / denom)) : 0
  return 1 - sim
}

/**
 * Unified SQLite Knowledge Base database replacing `@duckdb/node-api` & DuckDB VSS extensions.
 * Delegates to Rust `deepchat-storage` (`knowledge.*`) via `StorageProxy` when running under NSH,
 * and falls back to identical SQLite BLOB exact scan in standalone Vitest tests.
 */
export class KnowledgeDatabase implements KnowledgeDatabasePort {
  private readonly sqlitePath: string
  private proxyHandleId: string | null = null
  private localDb: Database.Database | null = null

  constructor(private readonly dbPath: string) {
    this.sqlitePath = dbPath.endsWith('.duckdb')
      ? `${dbPath.slice(0, -'.duckdb'.length)}.sqlite`
      : dbPath
  }

  async initialize(dimensions: number, _opts?: KnowledgeIndexOptions): Promise<void> {
    fs.mkdirSync(path.dirname(this.sqlitePath), { recursive: true })
    await this.openInternal(dimensions)
  }

  async open(): Promise<void> {
    fs.mkdirSync(path.dirname(this.sqlitePath), { recursive: true })
    await this.openInternal(undefined)
    await this.pauseAllRunningTasks()
  }

  private async openInternal(dimensions?: number): Promise<void> {
    const proxyRes = await callStorageProxyAsync<{ handleId: string }>('knowledge.open', {
      dbPath: this.sqlitePath,
      ...(dimensions !== undefined ? { dimensions } : {})
    }).catch(() => null)

    if (proxyRes?.handleId) {
      this.proxyHandleId = proxyRes.handleId
      return
    }

    const db = new Database(this.sqlitePath)
    db.pragma('journal_mode = WAL')
    db.pragma('synchronous = NORMAL')
    db.exec(`
      CREATE TABLE IF NOT EXISTS metadata (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS file (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        path TEXT NOT NULL,
        mime_type TEXT NOT NULL,
        status TEXT NOT NULL,
        uploaded_at INTEGER NOT NULL,
        metadata TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS chunk (
        id TEXT PRIMARY KEY,
        file_id TEXT NOT NULL,
        chunk_index INTEGER NOT NULL DEFAULT 0,
        content TEXT NOT NULL,
        status TEXT NOT NULL,
        error TEXT
      );
      CREATE INDEX IF NOT EXISTS idx_chunk_file_id ON chunk(file_id);
      CREATE TABLE IF NOT EXISTS vector (
        id TEXT PRIMARY KEY,
        file_id TEXT NOT NULL,
        chunk_id TEXT NOT NULL,
        embedding BLOB NOT NULL
      );
      CREATE INDEX IF NOT EXISTS idx_vector_file_id ON vector(file_id);
    `)
    if (dimensions !== undefined) {
      db.prepare("INSERT OR REPLACE INTO metadata (key, value) VALUES ('dimensions', ?)").run(
        String(dimensions)
      )
    }
    this.localDb = db
  }

  async close(): Promise<void> {
    if (this.proxyHandleId) {
      const id = this.proxyHandleId
      this.proxyHandleId = null
      await callStorageProxyAsync('knowledge.close', { handleId: id }).catch(() => {})
    }
    if (this.localDb) {
      this.localDb.close()
      this.localDb = null
    }
  }

  async destroy(): Promise<void> {
    if (this.proxyHandleId) {
      const id = this.proxyHandleId
      this.proxyHandleId = null
      await callStorageProxyAsync('knowledge.destroy', { handleId: id }).catch(() => {})
    }
    if (this.localDb) {
      this.localDb.close()
      this.localDb = null
    }
    for (const p of [
      this.sqlitePath,
      `${this.sqlitePath}-wal`,
      `${this.sqlitePath}-shm`,
      this.dbPath,
      `${this.dbPath}.wal`
    ]) {
      try {
        fs.rmSync(p, { recursive: true, force: true })
      } catch {}
    }
  }

  async insertVector(opts: KnowledgeVectorInsert): Promise<void> {
    await this.insertVectors([opts])
  }

  async insertVectors(records: KnowledgeVectorInsert[]): Promise<void> {
    if (!records.length) return
    if (this.proxyHandleId) {
      const chunks = await this.queryChunks({})
      const files = await this.listFiles()
      const chunkMap = new Map(chunks.map((c) => [c.id, c]))
      const fileMap = new Map(files.map((f) => [f.id, f]))
      await callStorageProxyAsync('knowledge.insertVectors', {
        handleId: this.proxyHandleId,
        records: records.map((r) => {
          const ch = chunkMap.get(r.chunkId)
          const fl = fileMap.get(r.fileId)
          return {
            id: r.chunkId,
            fileId: r.fileId,
            chunkId: r.chunkId,
            content: ch?.content ?? '',
            metadata: {
              from: fl?.name ?? '',
              filePath: fl?.path ?? '',
              content: ch?.content ?? ''
            },
            vector: Array.from(r.vector)
          }
        })
      })
      return
    }
    if (!this.localDb) throw new Error('KnowledgeDatabase is not open')
    const stmt = this.localDb.prepare(
      'INSERT OR REPLACE INTO vector (id, file_id, chunk_id, embedding) VALUES (?, ?, ?, ?)'
    )
    const tx = this.localDb.transaction((items: KnowledgeVectorInsert[]) => {
      for (const item of items) {
        stmt.run(item.chunkId, item.fileId, item.chunkId, encodeF32Blob(item.vector))
      }
    })
    tx(records)
  }

  async similarityQuery(vector: number[], options: KnowledgeQueryOptions): Promise<QueryResult[]> {
    const topK = options.topK ?? 10
    if (this.proxyHandleId) {
      const res = await callStorageProxyAsync<{
        results: Array<{
          id: string
          fileId: string
          content: string
          metadata: Record<string, unknown>
          distance: number
        }>
      }>('knowledge.similarityQuery', {
        handleId: this.proxyHandleId,
        vector: Array.from(vector),
        topK
      })
      return (res?.results ?? [])
        .filter((r) => (options.threshold !== undefined ? r.distance <= options.threshold : true))
        .map((r) => ({
          id: r.id,
          metadata: {
            from: String(r.metadata?.from ?? ''),
            filePath: String(r.metadata?.filePath ?? ''),
            content: String(r.metadata?.content ?? r.content ?? '')
          },
          distance: r.distance
        }))
    }
    if (!this.localDb) return []
    const rows = this.localDb
      .prepare(
        `SELECT v.id, v.embedding, c.content, f.name AS file_name, f.path AS file_path
         FROM vector v
         LEFT JOIN chunk c ON c.id = v.chunk_id
         LEFT JOIN file f ON f.id = v.file_id`
      )
      .all() as Array<{
      id: string
      embedding: Buffer
      content: string | null
      file_name: string | null
      file_path: string | null
    }>
    const scored: QueryResult[] = []
    for (const row of rows) {
      const vec = decodeF32Blob(
        Buffer.isBuffer(row.embedding) ? row.embedding : Buffer.from(row.embedding)
      )
      if (vec.length !== vector.length) continue
      const distance = exactDistance(vector, vec, options.metric)
      if (options.threshold !== undefined && distance > options.threshold) continue
      scored.push({
        id: row.id,
        metadata: {
          from: row.file_name ?? '',
          filePath: row.file_path ?? '',
          content: row.content ?? ''
        },
        distance
      })
    }
    scored.sort((a, b) => a.distance - b.distance)
    return scored.slice(0, topK)
  }

  async deleteVectorsByFile(id: string): Promise<void> {
    if (this.proxyHandleId) {
      await callStorageProxyAsync('knowledge.deleteVectorsByFile', {
        handleId: this.proxyHandleId,
        fileId: id
      })
      return
    }
    this.localDb?.prepare('DELETE FROM vector WHERE file_id = ?').run(id)
  }

  async insertFile(file: KnowledgeFileMessage): Promise<void> {
    await this.upsertFileInternal(file)
  }

  async updateFile(file: KnowledgeFileMessage): Promise<void> {
    await this.upsertFileInternal(file)
  }

  private async upsertFileInternal(file: KnowledgeFileMessage): Promise<void> {
    if (this.proxyHandleId) {
      await callStorageProxyAsync('knowledge.upsertFile', {
        handleId: this.proxyHandleId,
        file: {
          id: file.id,
          name: file.name,
          path: file.path,
          mimeType: file.mimeType,
          status: file.status,
          uploadedAt: Number(file.uploadedAt),
          metadata: file.metadata ?? {}
        }
      })
      return
    }
    if (!this.localDb) throw new Error('KnowledgeDatabase is not open')
    this.localDb
      .prepare(
        'INSERT OR REPLACE INTO file (id, name, path, mime_type, status, uploaded_at, metadata) VALUES (?, ?, ?, ?, ?, ?, ?)'
      )
      .run(
        file.id,
        file.name,
        file.path,
        file.mimeType,
        file.status,
        Number(file.uploadedAt),
        JSON.stringify(file.metadata ?? {})
      )
  }

  async queryFile(id: string): Promise<KnowledgeFileMessage | null> {
    const files = await this.listFiles()
    return files.find((f) => f.id === id) ?? null
  }

  async queryFiles(where: Partial<KnowledgeFileMessage>): Promise<KnowledgeFileMessage[]> {
    const files = await this.listFiles()
    return files.filter((file) =>
      Object.entries(where).every(([k, v]) => (file as unknown as Record<string, unknown>)[k] === v)
    )
  }

  async listFiles(): Promise<KnowledgeFileMessage[]> {
    if (this.proxyHandleId) {
      const res = await callStorageProxyAsync<{ files: KnowledgeFileMessage[] }>(
        'knowledge.listFiles',
        { handleId: this.proxyHandleId }
      )
      return res?.files ?? []
    }
    if (!this.localDb) return []
    const rows = this.localDb
      .prepare(
        'SELECT id, name, path, mime_type, status, uploaded_at, metadata FROM file ORDER BY uploaded_at DESC'
      )
      .all() as Array<{
      id: string
      name: string
      path: string
      mime_type: string
      status: KnowledgeTaskStatus
      uploaded_at: number
      metadata: string
    }>
    return rows.map((r) => {
      let metadata: KnowledgeFileMessage['metadata'] = { size: 0, totalChunks: 0 }
      try {
        metadata = JSON.parse(r.metadata) as KnowledgeFileMessage['metadata']
      } catch {}
      return {
        id: r.id,
        name: r.name,
        path: r.path,
        mimeType: r.mime_type,
        status: r.status,
        uploadedAt: Number(r.uploaded_at),
        metadata
      }
    })
  }

  async deleteFile(id: string): Promise<void> {
    if (this.proxyHandleId) {
      await callStorageProxyAsync('knowledge.deleteFile', {
        handleId: this.proxyHandleId,
        fileId: id
      })
      return
    }
    this.localDb?.prepare('DELETE FROM file WHERE id = ?').run(id)
  }

  async insertChunks(chunks: KnowledgeChunkMessage[]): Promise<void> {
    if (!chunks.length) return
    if (this.proxyHandleId) {
      await callStorageProxyAsync('knowledge.insertChunks', {
        handleId: this.proxyHandleId,
        chunks: chunks.map((c) => ({
          id: c.id,
          fileId: c.fileId,
          content: c.content,
          metadata: { chunkIndex: c.chunkIndex },
          status: c.status,
          error: c.error ?? null
        }))
      })
      return
    }
    if (!this.localDb) throw new Error('KnowledgeDatabase is not open')
    const stmt = this.localDb.prepare(
      'INSERT OR REPLACE INTO chunk (id, file_id, chunk_index, content, status, error) VALUES (?, ?, ?, ?, ?, ?)'
    )
    const tx = this.localDb.transaction((items: KnowledgeChunkMessage[]) => {
      for (const c of items) {
        stmt.run(c.id, c.fileId, c.chunkIndex, c.content, c.status, c.error ?? null)
      }
    })
    tx(chunks)
  }

  async updateChunkStatus(
    chunkId: string,
    status: KnowledgeTaskStatus,
    error?: string
  ): Promise<void> {
    if (this.proxyHandleId) {
      await callStorageProxyAsync('knowledge.updateChunkStatus', {
        handleId: this.proxyHandleId,
        chunkId,
        status,
        error: error ?? null
      })
      return
    }
    this.localDb
      ?.prepare('UPDATE chunk SET status = ?, error = ? WHERE id = ?')
      .run(status, error ?? null, chunkId)
  }

  async queryChunks(where: Partial<KnowledgeChunkMessage>): Promise<KnowledgeChunkMessage[]> {
    if (this.proxyHandleId) {
      const res = await callStorageProxyAsync<{
        chunks: Array<{
          id: string
          fileId: string
          content: string
          metadata?: { chunkIndex?: number }
          status: KnowledgeTaskStatus
          error?: string | null
        }>
      }>('knowledge.queryChunks', {
        handleId: this.proxyHandleId,
        ...(where.fileId ? { fileId: where.fileId } : {}),
        ...(where.status ? { status: where.status } : {})
      })
      return (res?.chunks ?? [])
        .map((c) => ({
          id: c.id,
          fileId: c.fileId,
          chunkIndex: Number(c.metadata?.chunkIndex ?? 0),
          content: c.content,
          status: c.status,
          ...(c.error ? { error: c.error } : {})
        }))
        .filter((c) =>
          Object.entries(where).every(
            ([k, v]) => (c as unknown as Record<string, unknown>)[k] === v
          )
        )
    }
    if (!this.localDb) return []
    const rows = this.localDb
      .prepare('SELECT id, file_id, chunk_index, content, status, error FROM chunk')
      .all() as Array<{
      id: string
      file_id: string
      chunk_index: number
      content: string
      status: KnowledgeTaskStatus
      error: string | null
    }>
    const all: KnowledgeChunkMessage[] = rows.map((r) => ({
      id: r.id,
      fileId: r.file_id,
      chunkIndex: Number(r.chunk_index ?? 0),
      content: r.content,
      status: r.status,
      ...(r.error ? { error: r.error } : {})
    }))
    return all.filter((c) =>
      Object.entries(where).every(([k, v]) => (c as unknown as Record<string, unknown>)[k] === v)
    )
  }

  async deleteChunksByFile(fileId: string): Promise<void> {
    if (this.proxyHandleId) {
      await callStorageProxyAsync('knowledge.deleteChunksByFile', {
        handleId: this.proxyHandleId,
        fileId
      })
      return
    }
    this.localDb?.prepare('DELETE FROM chunk WHERE file_id = ?').run(fileId)
  }

  async pauseAllRunningTasks(): Promise<void> {
    if (this.proxyHandleId) {
      await callStorageProxyAsync('knowledge.pauseAll', { handleId: this.proxyHandleId })
      return
    }
    this.localDb?.exec(`
      UPDATE file SET status = 'paused' WHERE status IN ('processing', 'pending');
      UPDATE chunk SET status = 'paused' WHERE status IN ('processing', 'pending');
    `)
  }

  async resumeAllPausedTasks(): Promise<void> {
    if (this.proxyHandleId) {
      await callStorageProxyAsync('knowledge.resumeAll', { handleId: this.proxyHandleId })
      return
    }
    this.localDb?.exec(`
      UPDATE file SET status = 'pending' WHERE status = 'paused';
      UPDATE chunk SET status = 'pending' WHERE status = 'paused';
    `)
  }
}
