import type { MemoryVectorRecord } from '../types'
import { LegacyVssUnavailableError } from './legacyVssLoader'

export const LEGACY_V1_MIGRATION_PAGE_SIZE = 50

export class MigrationAbandonFence {
  private abandoned = false
  private committed = false
  private progressListener: (() => void) | undefined

  abandon(): void {
    if (!this.committed) this.abandoned = true
  }

  markCommitted(): void {
    this.assertActive()
    this.committed = true
  }

  isAbandoned(): boolean {
    return this.abandoned
  }

  isCommitted(): boolean {
    return this.committed
  }

  onProgress(listener: () => void): void {
    this.progressListener = listener
  }

  markProgress(): void {
    this.assertActive()
    this.progressListener?.()
  }

  assertActive(): void {
    if (this.abandoned) {
      throw new LegacyV1MigrationAbandonedError()
    }
  }
}

export class LegacyV1MigrationAbandonedError extends Error {
  constructor() {
    super('[MemoryVectorStore] legacy v1 migration attempt was abandoned')
    this.name = 'LegacyV1MigrationAbandonedError'
  }
}

export interface LegacyV1EmbeddingIdentity {
  providerId: string
  modelId: string
  dimensions: number
}

/**
 * Legacy DuckDB v1 reader stub retained only for type compatibility after Wave 2 retired DuckDB.
 * Legacy `.duckdb` files are preserved untouched on disk while SQLite vector stores re-embed from
 * authoritative SQLite rows.
 */
export class LegacyV1Reader {
  static async open(
    _legacyPath: string,
    _expectedDimensions: number,
    _fence: MigrationAbandonFence
  ): Promise<LegacyV1Reader> {
    throw new LegacyVssUnavailableError(
      'DuckDB legacy v1 reader has been retired in favor of unified Rust SQLite vector storage'
    )
  }

  async readEmbeddingIdentity(
    _fence: MigrationAbandonFence
  ): Promise<LegacyV1EmbeddingIdentity | null> {
    return null
  }

  async countRows(_fence: MigrationAbandonFence): Promise<number> {
    return 0
  }

  async readPage(
    _afterId: string | null,
    _fence: MigrationAbandonFence
  ): Promise<MemoryVectorRecord[]> {
    return []
  }

  close(): void {}
}
