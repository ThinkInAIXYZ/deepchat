import type { SyncBackupInfo, CloudSyncResult } from '@shared/types/sync'
import { isValidWebdavUrl } from '@shared/webdav'
import { defineRouteContract, type } from '../common'

type CloudSyncProvider = 's3' | 'webdav'

type CloudSyncConfigView = {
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
  hasSecret: boolean
  hasWebdavPassword: boolean
  safeStorageAvailable: boolean
}

type CloudSyncConfigInput = {
  enabled?: boolean
  provider?: CloudSyncProvider
  endpoint?: string
  bucket?: string
  region?: string
  prefix?: string
  accessKeyId?: string
  secretAccessKey?: string
  webdavUrl?: string
  webdavUsername?: string
  webdavFolder?: string
  webdavPassword?: string
}

export const syncGetBackupStatusRoute = defineRouteContract({
  name: 'sync.getBackupStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ status: { isBackingUp: boolean; lastBackupTime: number } }>()
})

export const syncListBackupsRoute = defineRouteContract({
  name: 'sync.listBackups',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ backups: SyncBackupInfo[] }>()
})

export const syncStartBackupRoute = defineRouteContract({
  name: 'sync.startBackup',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ backup: SyncBackupInfo | null }>()
})

export const syncImportRoute = defineRouteContract({
  name: 'sync.import',
  input: type<{
    backupFile: string
    mode?: 'increment' | 'overwrite'
    legacyPassword?: string
  }>(),
  output: type<{
    result: {
      success: boolean
      message: string
      count?: number
      sourceDbType?: 'agent' | 'chat'
      importedSessions?: number
    }
  }>()
})

export const syncOpenFolderRoute = defineRouteContract({
  name: 'sync.openFolder',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ opened: true }>()
})

export const syncGetCloudConfigRoute = defineRouteContract({
  name: 'sync.getCloudConfig',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ config: CloudSyncConfigView }>()
})

export const syncSetCloudConfigRoute = defineRouteContract({
  name: 'sync.setCloudConfig',
  input: type<{ config: CloudSyncConfigInput }>(),
  output: type<{ config: CloudSyncConfigView }>()
})

export const syncTestCloudRoute = defineRouteContract({
  name: 'sync.testCloud',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ result: CloudSyncResult }>()
})

export const syncUploadToCloudRoute = defineRouteContract({
  name: 'sync.uploadToCloud',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ result: CloudSyncResult }>()
})

export const syncPullFromCloudRoute = defineRouteContract({
  name: 'sync.pullFromCloud',
  acceptsEmptyInput: true,
  input: type<{ mode?: 'increment' | 'overwrite' }>(),
  output: type<{ result: CloudSyncResult }>()
})
