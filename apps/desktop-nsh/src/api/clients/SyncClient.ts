import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/sync.events'
import * as routes from '@shared/contracts/routes/sync.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import type { CloudSyncConfigInput } from '@shared/types/sync'
import { getDeepchatBridge } from './core'

export function createSyncClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getBackupStatus() {
    const result = await bridge.invoke(routes.syncGetBackupStatusRoute.name, {})
    return result.status
  }

  async function listBackups() {
    const result = await bridge.invoke(routes.syncListBackupsRoute.name, {})
    return result.backups
  }

  async function startBackup() {
    const result = await bridge.invoke(routes.syncStartBackupRoute.name, {})
    return result.backup
  }

  async function importFromSync(
    backupFile: string,
    mode?: 'increment' | 'overwrite',
    legacyPassword?: string
  ) {
    const result = await bridge.invoke(routes.syncImportRoute.name, {
      backupFile,
      mode,
      ...(legacyPassword ? { legacyPassword } : {})
    })
    return result.result
  }

  async function openSyncFolder() {
    await bridge.invoke(routes.syncOpenFolderRoute.name, {})
  }

  async function getCloudConfig() {
    const result = await bridge.invoke(routes.syncGetCloudConfigRoute.name, {})
    return result.config
  }

  async function setCloudConfig(config: CloudSyncConfigInput) {
    const result = await bridge.invoke(routes.syncSetCloudConfigRoute.name, { config })
    return result.config
  }

  async function testCloudConnection() {
    const result = await bridge.invoke(routes.syncTestCloudRoute.name, {})
    return result.result
  }

  async function uploadToCloud() {
    const result = await bridge.invoke(routes.syncUploadToCloudRoute.name, {})
    return result.result
  }

  async function pullFromCloud(mode?: 'increment' | 'overwrite') {
    const result = await bridge.invoke(routes.syncPullFromCloudRoute.name, { mode })
    return result.result
  }

  function onBackupStarted(listener: (payload: { version: number }) => void) {
    return bridge.on(events.syncBackupStartedEvent.name, listener)
  }

  function onBackupCompleted(listener: (payload: { timestamp: number; version: number }) => void) {
    return bridge.on(events.syncBackupCompletedEvent.name, listener)
  }

  function onBackupError(listener: (payload: { error?: string; version: number }) => void) {
    return bridge.on(events.syncBackupErrorEvent.name, listener)
  }

  function onBackupStatusChanged(
    listener: (payload: {
      status: string
      previousStatus?: string
      lastSuccessfulBackupTime?: number
      failed?: boolean
      message?: string
      version: number
    }) => void
  ) {
    return bridge.on(events.syncBackupStatusChangedEvent.name, listener)
  }

  function onImportStarted(listener: (payload: { version: number }) => void) {
    return bridge.on(events.syncImportStartedEvent.name, listener)
  }

  function onImportCompleted(
    listener: (payload: DeepchatEventPayload<'sync.import.completed'>) => void
  ) {
    return bridge.on(events.syncImportCompletedEvent.name, listener)
  }

  function onImportError(listener: (payload: { error?: string; version: number }) => void) {
    return bridge.on(events.syncImportErrorEvent.name, listener)
  }

  return {
    getBackupStatus,
    listBackups,
    startBackup,
    importFromSync,
    openSyncFolder,
    getCloudConfig,
    setCloudConfig,
    testCloudConnection,
    uploadToCloud,
    pullFromCloud,
    onBackupStarted,
    onBackupCompleted,
    onBackupError,
    onBackupStatusChanged,
    onImportStarted,
    onImportCompleted,
    onImportError
  }
}

export type SyncClient = ReturnType<typeof createSyncClient>
