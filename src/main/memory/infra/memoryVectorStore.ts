import fs from 'node:fs'
import path from 'node:path'

import Database from '@/data/sqlite'
import { callStorageProxyAsync } from '@/data/storageProxyDatabase'
import type { MemoryPerfObserver } from '../ports'
import type {
  IMemoryVectorStore,
  MemoryVectorMatch,
  MemoryVectorQueryOptions,
  MemoryVectorRecord
} from '../types'
import { assertMemoryVectorDimensions } from './memoryVectorStoreFormat'

const QUARANTINE_FILE_SUFFIX = '.vec.sqlite.quarantine'

interface EmbeddingIdentity {
  providerId: string
  modelId: string
}

export interface MemoryVectorStorePaths {
  current: string
  staging: string
  quarantine: string
  legacy: string
}

export function createMemoryVectorStorePaths(
  memoryDbDir: string,
  agentId: string
): MemoryVectorStorePaths {
  const current = path.join(memoryDbDir, `${agentId}.vec.sqlite`)
  return {
    current,
    staging: `${current}.migrating`,
    quarantine: `${current}.quarantine`,
    legacy: path.join(memoryDbDir, `${agentId}.v2.duckdb`)
  }
}

function sqliteSidecars(filePath: string): string[] {
  return [filePath, `${filePath}-wal`, `${filePath}-shm`]
}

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
  metric: 'cosine' | 'l2sq' | 'ip'
): number {
  const n = Math.min(a.length, b.length)
  if (n === 0) return 1
  if (metric === 'l2sq') {
    let sum = 0
    for (let i = 0; i < n; i += 1) {
      const d = a[i] - b[i]
      sum += d * d
    }
    return sum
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
 * Unified SQLite BLOB exact-scan vector store replacing `@duckdb/node-api`.
 * - Under NSH host: delegates all vector persistence & SIMD-friendly exact scan to Rust
 *   `deepchat-storage` via authenticated `StorageProxy`.
 * - In standalone unit/eval tests: runs the identical SQLite BLOB exact cosine/L2sq/IP scan
 *   via Node's built-in SQLite adapter with zero native DuckDB bindings.
 */
export class MemoryVectorStore implements IMemoryVectorStore {
  private usable = true
  private proxyHandleId: string | null = null
  private localDb: Database.Database | null = null

  private constructor(
    private readonly dbPath: string,
    private readonly dimensions: number,
    private readonly metric: 'cosine' | 'l2sq' | 'ip',
    private readonly perfObserver?: MemoryPerfObserver
  ) {}

  static recoverQuarantinedStores(memoryDbDir: string): void {
    if (!fs.existsSync(memoryDbDir)) return
    try {
      for (const entry of fs.readdirSync(memoryDbDir)) {
        if (!entry.endsWith(QUARANTINE_FILE_SUFFIX)) continue
        const quarantinePath = path.join(memoryDbDir, entry)
        const current = quarantinePath.slice(0, -'.quarantine'.length)
        for (const f of [...sqliteSidecars(current), `${current}.migrating`, quarantinePath]) {
          try {
            fs.rmSync(f, { force: true })
          } catch {}
        }
      }
    } catch {}
  }

  static markQuarantined(paths: MemoryVectorStorePaths): void {
    try {
      fs.mkdirSync(path.dirname(paths.quarantine), { recursive: true })
      fs.writeFileSync(paths.quarantine, 'quarantined', 'utf8')
    } catch {}
  }

  static destroyFiles(paths: MemoryVectorStorePaths): void {
    for (const f of [...sqliteSidecars(paths.current), paths.staging, paths.quarantine]) {
      try {
        fs.rmSync(f, { force: true })
      } catch {}
    }
  }

  static async create(
    paths: MemoryVectorStorePaths,
    dimensions: number,
    embedding: EmbeddingIdentity,
    metric: 'cosine' | 'l2sq' | 'ip' = 'cosine',
    perfObserver?: MemoryPerfObserver
  ): Promise<MemoryVectorStore> {
    assertMemoryVectorDimensions(dimensions)
    fs.mkdirSync(path.dirname(paths.current), { recursive: true })

    if (fs.existsSync(paths.quarantine)) {
      MemoryVectorStore.destroyFiles(paths)
    }

    // Preserve any legacy DuckDB files non-destructively (never silently delete on upgrade).
    if (fs.existsSync(paths.legacy)) {
      const marker = path.join(path.dirname(paths.current), '.legacy-duckdb-preserved.json')
      if (!fs.existsSync(marker)) {
        try {
          fs.writeFileSync(
            marker,
            JSON.stringify({ legacyPath: paths.legacy, preserved: true, scannedAt: Date.now() }),
            'utf8'
          )
        } catch {}
      }
    }

    const store = new MemoryVectorStore(paths.current, dimensions, metric, perfObserver)
    const proxyRes = await callStorageProxyAsync<{ handleId: string }>('vector.open', {
      dbPath: paths.current,
      dimensions,
      providerId: embedding.providerId,
      modelId: embedding.modelId,
      metric
    }).catch(() => null)

    if (proxyRes?.handleId) {
      store.proxyHandleId = proxyRes.handleId
      return store
    }

    // Standalone SQLite exact-scan fallback for Vitest memory/eval suites.
    const db = new Database(paths.current)
    db.pragma('journal_mode = WAL')
    db.pragma('synchronous = NORMAL')
    db.exec(`
      CREATE TABLE IF NOT EXISTS embedding_meta (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        provider TEXT NOT NULL,
        model TEXT NOT NULL,
        dim INTEGER NOT NULL,
        format_version INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS memory_vector (
        memory_id TEXT PRIMARY KEY,
        embedding BLOB NOT NULL
      );
    `)
    const existing = db
      .prepare('SELECT provider, model, dim FROM embedding_meta WHERE id = 1')
      .get() as { provider: string; model: string; dim: number } | undefined
    if (
      !existing ||
      existing.provider !== embedding.providerId ||
      existing.model !== embedding.modelId ||
      existing.dim !== dimensions
    ) {
      db.exec('DELETE FROM memory_vector; DELETE FROM embedding_meta;')
      db.prepare(
        'INSERT INTO embedding_meta (id, provider, model, dim, format_version) VALUES (1, ?, ?, ?, 3)'
      ).run(embedding.providerId, embedding.modelId, dimensions)
    }
    store.localDb = db
    return store
  }

  isUsable(): boolean {
    return this.usable
  }

  async upsert(records: MemoryVectorRecord[]): Promise<void> {
    if (!records.length) return
    if (this.proxyHandleId) {
      await callStorageProxyAsync('vector.upsert', {
        handleId: this.proxyHandleId,
        records: records.map((r) => ({ memoryId: r.memoryId, embedding: Array.from(r.embedding) }))
      })
      return
    }
    if (!this.localDb) return
    const stmt = this.localDb.prepare(
      'INSERT OR REPLACE INTO memory_vector (memory_id, embedding) VALUES (?, ?)'
    )
    const tx = this.localDb.transaction((items: MemoryVectorRecord[]) => {
      for (const item of items) {
        if (item.embedding.length !== this.dimensions) {
          throw new Error(
            `[MemoryVectorStore] vector dimension mismatch: expected ${this.dimensions}, got ${item.embedding.length}`
          )
        }
        stmt.run(item.memoryId, encodeF32Blob(item.embedding))
      }
    })
    tx(records)
  }

  async query(
    embedding: number[],
    options: MemoryVectorQueryOptions
  ): Promise<MemoryVectorMatch[]> {
    if (this.proxyHandleId) {
      const res = await callStorageProxyAsync<{
        matches: Array<{ id: string; distance: number }>
      }>('vector.query', {
        handleId: this.proxyHandleId,
        vector: Array.from(embedding),
        topK: options.topK
      })
      const matches = res?.matches ?? []
      this.perfObserver?.increment('materializedRows', matches.length)
      return matches.map((m) => ({ memoryId: m.id, distance: m.distance }))
    }
    if (!this.localDb) return []
    const rows = this.localDb
      .prepare('SELECT memory_id, embedding FROM memory_vector')
      .all() as Array<{ memory_id: string; embedding: Buffer }>
    const scored: MemoryVectorMatch[] = []
    for (const row of rows) {
      const vec = decodeF32Blob(
        Buffer.isBuffer(row.embedding) ? row.embedding : Buffer.from(row.embedding)
      )
      if (vec.length !== this.dimensions) continue
      scored.push({
        memoryId: row.memory_id,
        distance: exactDistance(embedding, vec, this.metric)
      })
    }
    scored.sort((a, b) => a.distance - b.distance || a.memoryId.localeCompare(b.memoryId))
    const top = scored.slice(0, options.topK)
    this.perfObserver?.increment('materializedRows', top.length)
    return top
  }

  async queryByMemoryId(
    memoryId: string,
    options: MemoryVectorQueryOptions
  ): Promise<MemoryVectorMatch[]> {
    if (this.proxyHandleId) {
      // Query stored vector via SQLite fallback path if local, or fetch via StorageProxy
      const local = new Database(this.dbPath, { readonly: true })
      try {
        const row = local
          .prepare('SELECT embedding FROM memory_vector WHERE memory_id = ? LIMIT 1')
          .get(memoryId) as { embedding?: Buffer } | undefined
        if (!row?.embedding) return []
        const vec = Array.from(
          decodeF32Blob(Buffer.isBuffer(row.embedding) ? row.embedding : Buffer.from(row.embedding))
        )
        const hits = await this.query(vec, { topK: options.topK + 1 })
        return hits.filter((m) => m.memoryId !== memoryId).slice(0, options.topK)
      } finally {
        local.close()
      }
    }
    if (!this.localDb) return []
    const row = this.localDb
      .prepare('SELECT embedding FROM memory_vector WHERE memory_id = ? LIMIT 1')
      .get(memoryId) as { embedding?: Buffer } | undefined
    if (!row?.embedding) return []
    const vec = Array.from(
      decodeF32Blob(Buffer.isBuffer(row.embedding) ? row.embedding : Buffer.from(row.embedding))
    )
    const hits = await this.query(vec, { topK: options.topK + 1 })
    return hits.filter((m) => m.memoryId !== memoryId).slice(0, options.topK)
  }

  async deleteByMemoryIds(memoryIds: string[]): Promise<void> {
    if (!memoryIds.length) return
    if (this.proxyHandleId) {
      await callStorageProxyAsync('vector.delete', {
        handleId: this.proxyHandleId,
        ids: memoryIds
      })
      return
    }
    if (!this.localDb) return
    const stmt = this.localDb.prepare('DELETE FROM memory_vector WHERE memory_id = ?')
    const tx = this.localDb.transaction((ids: string[]) => {
      for (const id of ids) stmt.run(id)
    })
    tx(memoryIds)
  }

  async listMemoryIds(afterId: string | null, limit: number): Promise<string[]> {
    const capped = Math.max(0, Math.floor(limit))
    if (capped === 0) return []
    const db = this.localDb ?? new Database(this.dbPath, { readonly: true })
    const ownsDb = !this.localDb
    try {
      const rows = afterId
        ? (db
            .prepare(
              'SELECT memory_id FROM memory_vector WHERE memory_id > ? ORDER BY memory_id LIMIT ?'
            )
            .all(afterId, capped) as Array<{ memory_id: string }>)
        : (db
            .prepare('SELECT memory_id FROM memory_vector ORDER BY memory_id LIMIT ?')
            .all(capped) as Array<{ memory_id: string }>)
      this.perfObserver?.increment('materializedRows', rows.length)
      return rows.map((r) => String(r.memory_id))
    } finally {
      if (ownsDb) db.close()
    }
  }

  async close(): Promise<void> {
    if (this.proxyHandleId) {
      const id = this.proxyHandleId
      this.proxyHandleId = null
      await callStorageProxyAsync('vector.close', { handleId: id }).catch(() => {})
    }
    if (this.localDb) {
      this.localDb.close()
      this.localDb = null
    }
  }
}
