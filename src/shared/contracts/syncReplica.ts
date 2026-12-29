import type { SyncNativeTransfer } from './syncNative'

export const SYNC_REPLICA_PREFIX = '/sync/v2'
export const SYNC_QUIET_MS = 15_000
export const SYNC_MIN_INTERVAL_MS = 60_000
export const SYNC_MAX_WAIT_MS = 120_000
export const SYNC_PART_BYTES = 16 * 1024 * 1024
export const SYNC_MAX_BATCH_BYTES = 32 * 1024 * 1024
export const SYNC_TARGET_BATCH_BYTES = 8 * 1024 * 1024
export const SYNC_MAX_UNITS = 128

export type SyncRow = Record<string, string | number | null>

export interface SyncUnit {
  kind: string
  id: string
  modifiedAt: number
  origin: string
  revision: number
  deleted: boolean
  tables: Record<string, SyncRow[]>
}

export interface SyncBatch {
  protocol: 2
  replicaId: string
  after: number
  through: number
  units: SyncUnit[]
}

export interface SyncReplicaInfo {
  protocol: 2
  hostId: string
  replicaId: string
  revision: number
  writable: boolean
  nativeProfiles?: 1
}

export interface SyncBatchManifest {
  id: string
  size: number
  parts: number
  through: number
  replicaId: string
  nativeProfile?: SyncNativeTransfer
}

export interface SyncAutomaticStatus {
  enabled: boolean
  phase: 'off' | 'idle' | 'waiting' | 'syncing' | 'busy' | 'offline' | 'failed'
  lastSuccessAt: number | null
  error: string | null
}
