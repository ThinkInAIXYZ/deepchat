import fs from 'fs'
import path from 'path'
import { pipeline } from 'stream/promises'
import { Operator, RetryLayer, TimeoutLayer, type Entry } from 'opendal'
import type { ResolvedCloudSyncConfig, SyncBackupInfo } from '@shared/types/sync'

const BACKUP_FILE_NAME_REGEX = /^backup-\d+\.zip$/

const toOpendalRoot = (folder: string): string => {
  const normalized = folder.replace(/^\/+|\/+$/g, '')
  return normalized ? `/${normalized}` : '/'
}

const buildOperatorOptions = (
  config: ResolvedCloudSyncConfig
): { scheme: 's3' | 'webdav'; options: Record<string, string> } => {
  if (config.provider === 'webdav') {
    const options: Record<string, string> = {
      root: toOpendalRoot(config.folder),
      endpoint: config.url.replace(/\/+$/, '')
    }
    if (config.username) {
      options.username = config.username
      options.password = config.password
    }
    return { scheme: 'webdav', options }
  }

  return {
    scheme: 's3',
    options: {
      root: toOpendalRoot(config.prefix),
      endpoint: config.endpoint,
      bucket: config.bucket,
      region: config.region || 'auto',
      access_key_id: config.accessKeyId,
      secret_access_key: config.secretAccessKey,
      enable_exact_buf_write: 'true'
    }
  }
}

export class CloudStorageService {
  private readonly operator: Operator
  private readonly provider: ResolvedCloudSyncConfig['provider']

  constructor(config: ResolvedCloudSyncConfig) {
    this.provider = config.provider
    const { scheme, options } = buildOperatorOptions(config)
    this.operator = new Operator(scheme, options)

    const timeout = new TimeoutLayer()
    timeout.timeout = 30_000
    timeout.ioTimeout = 30_000
    this.operator.layer(timeout.build())

    const retry = new RetryLayer()
    retry.maxTimes = 3
    retry.jitter = true
    this.operator.layer(retry.build())
  }

  public async testConnection(): Promise<void> {
    if (this.provider === 'webdav') {
      // A WebDAV list of a missing folder succeeds with no entries and so proves nothing.
      // Creating the folder (a no-op when it exists) checks the URL and the credentials.
      await this.operator.createDir('/')
    }
    const lister = await this.operator.lister('/', { limit: 1 })
    await lister.next()
  }

  public async uploadBackup(localZipPath: string, fileName: string): Promise<void> {
    const writer = await this.operator.writer(fileName, { contentType: 'application/zip' })
    await pipeline(fs.createReadStream(localZipPath), writer.createWriteStream())
  }

  public async listRemoteBackups(): Promise<SyncBackupInfo[]> {
    const backups: SyncBackupInfo[] = []
    const lister = await this.operator.lister('/', { recursive: this.provider === 's3' })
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
