export const SYNC_HOST_PROTOCOL_VERSION = 1 as const
export const SYNC_HOST_PROTOCOL_NAME = 'sync/v1' as const

export const SYNC_HOST_PATH_PREFIX = '/sync/v1'
export const SYNC_HOST_HANDSHAKE_PATH = `${SYNC_HOST_PATH_PREFIX}/handshake`
export const SYNC_HOST_PAIR_PATH = `${SYNC_HOST_PATH_PREFIX}/pair`
export const SYNC_HOST_STATUS_PATH = `${SYNC_HOST_PATH_PREFIX}/status`
export const SYNC_HOST_SNAPSHOT_PATH = `${SYNC_HOST_PATH_PREFIX}/snapshot`
export const SYNC_HOST_PREPARE_PATH = `${SYNC_HOST_PATH_PREFIX}/prepare`
export const SYNC_HOST_PUSH_PATH = `${SYNC_HOST_PATH_PREFIX}/push`
export const SYNC_HOST_EVENTS_PATH = `${SYNC_HOST_PATH_PREFIX}/events`

export const SYNC_HOST_MAX_HEADER_BYTES = 8 * 1024
export const SYNC_HOST_MAX_CONNECTIONS = 32
export const SYNC_HOST_REQUEST_RECEIVE_TIMEOUT_MS = 60_000
export const SYNC_HOST_PAIR_BODY_MAX_BYTES = 4 * 1024
export const SYNC_HOST_RATE_LIMIT_WINDOW_MS = 60_000
export const SYNC_HOST_RATE_LIMIT_REQUESTS_PER_WINDOW = 120
export const SYNC_HOST_RATE_LIMIT_MAX_KEYS = 1024
export const SYNC_HOST_PAIRING_CODE_TTL_MS = 5 * 60_000
export const SYNC_HOST_PAIR_FAILURE_WINDOW_MS = 5 * 60_000
export const SYNC_HOST_PAIR_MAX_FAILURES_PER_WINDOW = 20
export const SYNC_HOST_PAIR_FAILURE_MAX_KEYS = 1024
export const SYNC_HOST_DEVICE_TOKEN_BYTES = 32
export const SYNC_HOST_DEVICE_NAME_MAX_LENGTH = 120
export const SYNC_HOST_MAX_PUSH_PART_BYTES = 32 * 1024 * 1024
export const SYNC_HOST_AUDIT_LIMIT = 500

export const SYNC_HOST_BIND_FAILED_ERROR = 'sync.tunnel.error.bindFailed'

export const SYNC_HOST_SNAPSHOT_ID_HEADER = 'x-deepchat-snapshot-id'
export const SYNC_HOST_SNAPSHOT_HASH_HEADER = 'x-deepchat-snapshot-sha256'
export const SYNC_HOST_DEVICE_HEADER = 'x-deepchat-device-id'

export type SyncHostCapability = 'snapshot' | 'range' | 'prepare' | 'push' | 'events'

export interface SyncHostHandshake {
  protocol: typeof SYNC_HOST_PROTOCOL_NAME
  protocolVersion: number
  hostId: string
  appVersion: string
  capabilities: SyncHostCapability[]
  encryption: {
    payload: 'none'
    transport: 'tls'
  }
}

export interface SyncHostSnapshotInfo {
  fileName: string
  size: number
  sha256: string
  backupFormatVersion: number | null
  databaseEncrypted: boolean
}

export interface SyncHostStatus {
  snapshot: SyncHostSnapshotInfo | null
  serverTime: number
  preparing: boolean
  preparationError: string | null
}

export interface SyncHostPairRequest {
  code: string
  deviceName: string
  bidirectional?: boolean
  replicaId?: string
}

export interface SyncHostPairResponse {
  deviceId: string
  deviceName: string
  token: string
}

export interface SyncHostDeviceView {
  deviceId: string
  name: string
  createdAt: number
  expiresAt: number | null
  lastSeenAt: number | null
  revoked: boolean
  writable: boolean
  requestedWrite: boolean
}

export interface SyncHostAuditEntry {
  at: number
  method: string
  path: string
  status: number
  bytes: number
  deviceId: string | null
  clientIp: string | null
  suppressed: number
}
