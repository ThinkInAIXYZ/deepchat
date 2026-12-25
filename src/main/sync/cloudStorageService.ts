import fs from 'node:fs'
import path from 'node:path'
import { getHostPorts } from '@/host/runtime'
import type { ResolvedCloudSyncConfig, SyncBackupInfo } from '@shared/types/sync'

/**
 * Cloud backup storage adapter delegating all S3 / WebDAV I/O to the native Rust
 * `opendal` engine in `deepchat-infra` via `HostPorts.nativeBridge`.
 */
export class CloudStorageService {
  private readonly config: ResolvedCloudSyncConfig

  constructor(config: ResolvedCloudSyncConfig) {
    this.config = config
  }

  private requireNativeBridge() {
    const bridge = getHostPorts().nativeBridge
    if (!bridge?.isAvailable('infra_cloud_storage')) {
      throw new Error('sync.error.cloudComponentUnavailable')
    }
    return bridge
  }

  public async testConnection(): Promise<void> {
    const bridge = this.requireNativeBridge()
    await bridge.request(
      'cloudStorage.testConnection',
      { config: this.config },
      { timeoutMs: 45_000, capability: 'infra_cloud_storage' }
    )
  }

  public async uploadBackup(localZipPath: string, fileName: string): Promise<void> {
    const bridge = this.requireNativeBridge()
    await bridge.request(
      'cloudStorage.uploadBackup',
      { config: this.config, localZipPath, fileName },
      { timeoutMs: 120_000, capability: 'infra_cloud_storage' }
    )
  }

  public async listRemoteBackups(): Promise<SyncBackupInfo[]> {
    const bridge = this.requireNativeBridge()
    const res = await bridge.request<{ backups?: SyncBackupInfo[] }>(
      'cloudStorage.listRemoteBackups',
      { config: this.config },
      { timeoutMs: 45_000, capability: 'infra_cloud_storage' }
    )
    return Array.isArray(res?.backups) ? res.backups : []
  }

  public async downloadLatest(targetDir: string): Promise<string | null> {
    fs.mkdirSync(targetDir, { recursive: true })
    const bridge = this.requireNativeBridge()
    const res = await bridge.request<{ fileName?: string | null }>(
      'cloudStorage.downloadLatest',
      { config: this.config, targetDir: path.resolve(targetDir) },
      { timeoutMs: 120_000, capability: 'infra_cloud_storage' }
    )
    return typeof res?.fileName === 'string' && res.fileName.length > 0 ? res.fileName : null
  }
}
