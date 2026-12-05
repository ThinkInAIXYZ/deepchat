import { createHash } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { readBackupManifest } from '../backupArchive'
import type { SyncBackupInfo } from '@shared/types/sync'

export interface SyncHostSnapshot {
  fileName: string
  filePath: string
  size: number
  sha256: string
  backupFormatVersion: number | null
  databaseEncrypted: boolean
}

interface CachedDigest {
  size: number
  mtimeMs: number
  ino: number
  ctimeMs: number
  sha256: string
  backupFormatVersion: number | null
  databaseEncrypted: boolean
}

const BACKUP_FILE_NAME_REGEX = /^backup-\d+\.zip$/

async function digestFile(
  filePath: string
): Promise<{ sha256: string; backupFormatVersion: number | null; databaseEncrypted: boolean }> {
  const sha256 = await new Promise<string>((resolve, reject) => {
    const hash = createHash('sha256')
    const stream = fs.createReadStream(filePath, { highWaterMark: 512 * 1024 })
    stream.on('data', (chunk) => hash.update(chunk))
    stream.on('error', reject)
    stream.on('end', () => resolve(hash.digest('hex')))
  })

  const manifest = await readBackupManifest(filePath)

  const version = manifest?.version
  return {
    sha256,
    backupFormatVersion: typeof version === 'number' && Number.isInteger(version) ? version : null,
    databaseEncrypted: manifest?.databaseEncrypted === true
  }
}

export class SyncHostSnapshotSource {
  private readonly digests = new Map<string, CachedDigest>()
  private readonly inFlight = new Map<string, Promise<SyncHostSnapshot | null>>()

  constructor(
    private readonly deps: {
      listBackups: () => Promise<SyncBackupInfo[]>
      getFolderPath: () => string
      logger?: { warn(message: string, meta?: unknown): void }
    }
  ) {}

  async current(): Promise<SyncHostSnapshot | null> {
    const pending = this.inFlight.get('current')
    if (pending) return pending
    const run = this.resolveCurrent().finally(() => {
      this.inFlight.delete('current')
    })
    this.inFlight.set('current', run)
    return run
  }

  private async resolveCurrent(): Promise<SyncHostSnapshot | null> {
    try {
      return await this.resolveCurrentInner()
    } catch (error) {
      this.deps.logger?.warn('[SyncHost] Snapshot resolution failed', {
        error: error instanceof Error ? error.message : String(error)
      })
      return null
    }
  }

  private async resolveCurrentInner(): Promise<SyncHostSnapshot | null> {
    const backups = (await this.deps.listBackups()).filter((backup) =>
      BACKUP_FILE_NAME_REGEX.test(backup.fileName)
    )
    if (backups.length === 0) return null
    const latest = [...backups].sort((left, right) => right.createdAt - left.createdAt)[0]
    const filePath = path.join(this.deps.getFolderPath(), latest.fileName)

    let stat: fs.Stats
    try {
      stat = await fs.promises.stat(filePath)
    } catch {
      return null
    }

    const cached = this.digests.get(latest.fileName)
    if (
      cached &&
      cached.size === stat.size &&
      cached.mtimeMs === stat.mtimeMs &&
      cached.ino === stat.ino &&
      cached.ctimeMs === stat.ctimeMs
    ) {
      return {
        fileName: latest.fileName,
        filePath,
        size: stat.size,
        sha256: cached.sha256,
        backupFormatVersion: cached.backupFormatVersion,
        databaseEncrypted: cached.databaseEncrypted
      }
    }

    for (let attempt = 0; attempt < 2; attempt += 1) {
      const digest = await digestFile(filePath)
      const after = await fs.promises.stat(filePath).catch(() => null)
      if (!after) {
        return null
      }
      if (
        after.size !== stat.size ||
        after.mtimeMs !== stat.mtimeMs ||
        after.ino !== stat.ino ||
        after.ctimeMs !== stat.ctimeMs
      ) {
        if (attempt === 1) return null
        stat = after
        continue
      }
      this.digests.set(latest.fileName, {
        size: stat.size,
        mtimeMs: stat.mtimeMs,
        ino: stat.ino,
        ctimeMs: stat.ctimeMs,
        ...digest
      })
      this.forgetOtherEntries(latest.fileName)
      return { fileName: latest.fileName, filePath, size: stat.size, ...digest }
    }
    return null
  }

  private forgetOtherEntries(keepFileName: string): void {
    for (const key of this.digests.keys()) {
      if (key !== keepFileName) this.digests.delete(key)
    }
  }
}
