import { defineEventContract, type } from '../common'

export const syncBackupStartedEvent = defineEventContract({
  name: 'sync.backup.started',
  payload: type<{ version: number }>()
})

export const syncBackupCompletedEvent = defineEventContract({
  name: 'sync.backup.completed',
  payload: type<{ timestamp: number; version: number }>()
})

export const syncBackupErrorEvent = defineEventContract({
  name: 'sync.backup.error',
  payload: type<{ error?: string; version: number }>()
})

export const syncBackupStatusChangedEvent = defineEventContract({
  name: 'sync.backup.status.changed',
  payload: type<{
    status: string
    previousStatus?: string
    lastSuccessfulBackupTime?: number
    failed?: boolean
    message?: string
    version: number
  }>()
})

export const syncImportStartedEvent = defineEventContract({
  name: 'sync.import.started',
  payload: type<{ version: number }>()
})

export const syncImportCompletedEvent = defineEventContract({
  name: 'sync.import.completed',
  payload: type<{ version: number; mode?: 'increment' | 'overwrite' }>()
})

export const syncImportErrorEvent = defineEventContract({
  name: 'sync.import.error',
  payload: type<{ error?: string; version: number }>()
})

export const syncDeviceChangedEvent = defineEventContract({
  name: 'sync.device.changed',
  payload: type<{ version: number }>()
})
