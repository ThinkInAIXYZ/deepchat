import fs from 'fs'
import path from 'path'
import { pipeline } from 'stream/promises'
import { Operator, RetryLayer, TimeoutLayer, type Entry } from 'opendal'
import type { ResolvedCloudSyncConfig, SyncBackupInfo } from '@shared/types/sync'

const BACKUP_FILE_NAME_REGEX = /^backup-\d+\.zip$/

export class CloudStorageService {
  private readonly operator: Operator
  private readonly prefix: string

  constructor(config: ResolvedCloudSyncConfig) {
    this.prefix = config.prefix.replace(/^\/+|\/+$/g, '')
    this.operator = new Operator('s3', {
      root: this.toOpendalRoot(this.prefix),
      endpoint: config.endpoint,
      bucket: config.bucket,
      region: config.region || 'auto',
      access_key_id: config.accessKeyId,
      secret_access_key: config.secretAccessKey,
      enable_exact_buf_write: 'true'
    })

    const timeout = new TimeoutLayer()
    timeout.timeout = 30_000
    timeout.ioTimeout = 30_000
    this.operator.layer(timeout.build())

    const retry = new RetryLayer()
    retry.maxTimes = 3
    retry.jitter = true
    this.operator.layer(retry.build())
  }

  private toOpendalRoot(prefix: string): string {
    return prefix ? `/${prefix}` : '/'
  }

  public async testConnection(): Promise<void> {
    const lister = await this.operator.lister('/', { limit: 1 })
    await lister.next()
  }

  public async uploadBackup(localZipPath: string, fileName: string): Promise<void> {
    const writer = await this.operator.writer(fileName, { contentType: 'application/zip' })
    await pipeline(fs.createReadStream(localZipPath), writer.createWriteStream())
  }

  public async listRemoteBackups(): Promise<SyncBackupInfo[]> {
    const backups: SyncBackupInfo[] = []
    const lister = await this.operator.lister('/', { recursive: true })
    let entry: Entry | null

    while ((entry = await lister.next()) !== null) {
      const info = this.toBackupInfo(entry)
      if (info) {
        backups.push(info)
      }
    }

    return backups.sort((a, b) => b.createdAt - a.createdAt)
  }

  private toBackupInfo(entry: Entry): SyncBackupInfo | null {
    const key = entry.path()
    if (!key) {
      return null
    }
    const fileName = key.split('/').pop() || ''
    if (!BACKUP_FILE_NAME_REGEX.test(fileName)) {
      return null
    }
    const match = fileName.match(/backup-(\d+)\.zip$/)
    const metadata = entry.metadata()
    const createdAt = match
      ? Number(match[1])
      : metadata.lastModified
        ? Date.parse(metadata.lastModified)
        : 0
    return { fileName, createdAt, size: Number(metadata.contentLength ?? 0n) }
  }

  public async downloadLatest(targetDir: string): Promise<string | null> {
    const remoteBackups = await this.listRemoteBackups()
    if (remoteBackups.length === 0) {
      return null
    }

    const latest = remoteBackups[0]
    fs.mkdirSync(targetDir, { recursive: true })
    const targetPath = path.join(targetDir, latest.fileName)
    const reader = await this.operator.reader(latest.fileName)
    await pipeline(reader.createReadStream(), fs.createWriteStream(targetPath))
    return latest.fileName
  }
}
