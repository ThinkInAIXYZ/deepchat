export type CloudSyncProvider = 's3' | 'webdav'

export interface CloudSyncConfigBase {
  enabled: boolean
  provider: CloudSyncProvider
  endpoint: string
  bucket: string
  region: string
  prefix: string
  accessKeyId: string
  webdavUrl: string
  webdavUsername: string
  webdavFolder: string
}

export interface CloudSyncConfigView extends CloudSyncConfigBase {
  hasSecret: boolean
  hasWebdavPassword: boolean
  safeStorageAvailable: boolean
}

export interface CloudSyncConfigInput extends Partial<CloudSyncConfigBase> {
  secretAccessKey?: string
  webdavPassword?: string
}

export interface ResolvedS3CloudSyncConfig {
  provider: 's3'
  endpoint: string
  bucket: string
  region: string
  prefix: string
  accessKeyId: string
  secretAccessKey: string
}

export interface ResolvedWebdavCloudSyncConfig {
  provider: 'webdav'
  url: string
  username: string
  password: string
  folder: string
}

export type ResolvedCloudSyncConfig = ResolvedS3CloudSyncConfig | ResolvedWebdavCloudSyncConfig

export interface CloudSyncResult {
  success: boolean
  message: string
  fileName?: string
  count?: number
  sourceDbType?: 'agent' | 'chat'
  importedSessions?: number
}

export interface SyncBackupInfo {
  fileName: string
  createdAt: number
  size: number
}
