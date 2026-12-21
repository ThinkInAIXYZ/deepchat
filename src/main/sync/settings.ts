import { getHostPorts } from '@/host/runtime'
import path from 'node:path'
import type { SecretStore } from '@/config/secretStore'
import type { SettingsStore } from '@/config/settingsStore'
import type { DeepchatEventPublisher } from '@shared/contracts/events'
import { isSameWebdavAccount, isValidWebdavUrl } from '@shared/webdav'
import type {
  CloudSyncConfigBase,
  CloudSyncConfigInput,
  CloudSyncConfigView,
  ResolvedCloudSyncConfig
} from '@shared/types/sync'

const CLOUD_SYNC_BASE_KEY = 'cloudSyncConfig'
const CLOUD_SYNC_SECRET_KEY = 'cloudSyncSecret'
const CLOUD_SYNC_WEBDAV_SECRET_KEY = 'cloudSyncWebdavSecret'

export class SyncSettings {
  constructor(
    private readonly settings: SettingsStore,
    private readonly secrets: SecretStore,
    private readonly publishEvent: DeepchatEventPublisher
  ) {}

  getEnabled(): boolean {
    return this.settings.get<boolean>('syncEnabled') ?? false
  }

  setEnabled(enabled: boolean): void {
    this.settings.set('syncEnabled', enabled)
    this.publishChanged()
  }

  getFolderPath(): string {
    return (
      this.settings.get<string>('syncFolderPath') ||
      path.join(getHostPorts().paths.getPath('home'), 'DeepchatSync')
    )
  }

  setFolderPath(folderPath: string): void {
    this.settings.set('syncFolderPath', folderPath)
    this.publishChanged()
  }

  getLastSyncTime(): number {
    return this.settings.get<number>('lastSyncTime') ?? 0
  }

  setLastSyncTime(time: number): void {
    this.settings.set('lastSyncTime', time)
  }

  getCloudConfig(): CloudSyncConfigView {
    const base = this.getCloudBase()
    return {
      ...base,
      hasSecret: Boolean(this.secrets.get(CLOUD_SYNC_SECRET_KEY)),
      hasWebdavPassword: Boolean(this.secrets.get(CLOUD_SYNC_WEBDAV_SECRET_KEY)),
      safeStorageAvailable: this.secrets.isAvailable()
    }
  }

  setCloudConfig(config: CloudSyncConfigInput): CloudSyncConfigView {
    const current = this.getCloudBase()
    const next: CloudSyncConfigBase = {
      enabled: config.enabled ?? current.enabled,
      provider: config.provider ?? current.provider,
      endpoint: config.endpoint ?? current.endpoint,
      bucket: config.bucket ?? current.bucket,
      region: config.region ?? current.region,
      prefix: config.prefix ?? current.prefix,
      accessKeyId: config.accessKeyId ?? current.accessKeyId,
      webdavUrl: config.webdavUrl ?? current.webdavUrl,
      webdavUsername: config.webdavUsername?.trim() ?? current.webdavUsername,
      webdavFolder: config.webdavFolder ?? current.webdavFolder
    }
    const accountChanged = !isSameWebdavAccount(current, next)
    const secretUpdates = [
      { key: CLOUD_SYNC_SECRET_KEY, value: config.secretAccessKey || undefined },
      {
        key: CLOUD_SYNC_WEBDAV_SECRET_KEY,
        value: config.webdavPassword || (accountChanged ? '' : undefined)
      }
    ]
      .filter((update): update is { key: string; value: string } => update.value !== undefined)
      .map(({ key, value }) => ({
        key,
        previous: this.secrets.getWrapped(key),
        next: value ? this.secrets.wrap(value) : undefined
      }))

    const written: typeof secretUpdates = []
    try {
      for (const update of secretUpdates) {
        if (update.next === undefined) {
          this.secrets.restoreWrapped(update.key, undefined)
        } else {
          this.secrets.setWrapped(update.key, update.next)
        }
        written.push(update)
      }
      this.settings.set(CLOUD_SYNC_BASE_KEY, next)
    } catch (error) {
      for (const update of written) {
        this.secrets.restoreWrapped(update.key, update.previous)
      }
      throw error
    }

    return this.getCloudConfig()
  }

  getResolvedCloudConfig(): ResolvedCloudSyncConfig | null {
    const base = this.getCloudBase()
    if (base.provider === 'webdav') {
      const password = base.webdavUsername ? this.secrets.get(CLOUD_SYNC_WEBDAV_SECRET_KEY) : ''
      if (!isValidWebdavUrl(base.webdavUrl) || (base.webdavUsername && !password)) {
        return null
      }
      return {
        provider: 'webdav',
        url: base.webdavUrl,
        username: base.webdavUsername,
        password,
        folder: base.webdavFolder
      }
    }

    const secretAccessKey = this.secrets.get(CLOUD_SYNC_SECRET_KEY)
    if (!base.endpoint || !base.bucket || !base.accessKeyId || !secretAccessKey) {
      return null
    }
    return {
      provider: 's3',
      endpoint: base.endpoint,
      bucket: base.bucket,
      region: base.region,
      prefix: base.prefix,
      accessKeyId: base.accessKeyId,
      secretAccessKey
    }
  }

  private getCloudBase(): CloudSyncConfigBase {
    const stored = this.settings.get<Partial<CloudSyncConfigBase>>(CLOUD_SYNC_BASE_KEY)
    return {
      enabled: stored?.enabled ?? false,
      provider: stored?.provider === 'webdav' ? 'webdav' : 's3',
      endpoint: stored?.endpoint ?? '',
      bucket: stored?.bucket ?? '',
      region: stored?.region ?? 'auto',
      prefix: stored?.prefix ?? 'deepchat-backups',
      accessKeyId: stored?.accessKeyId ?? '',
      webdavUrl: stored?.webdavUrl ?? '',
      webdavUsername: stored?.webdavUsername ?? '',
      webdavFolder: stored?.webdavFolder ?? 'deepchat-backups'
    }
  }

  private publishChanged(): void {
    this.publishEvent('config.syncSettings.changed', {
      enabled: this.getEnabled(),
      folderPath: this.getFolderPath(),
      version: Date.now()
    })
  }
}
