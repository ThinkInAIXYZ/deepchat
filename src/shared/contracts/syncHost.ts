import { z } from 'zod'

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

export const SyncHostCapabilitySchema = z.enum(['snapshot', 'range', 'prepare', 'push', 'events'])
export type SyncHostCapability = z.infer<typeof SyncHostCapabilitySchema>

export const SyncHostHandshakeSchema = z.object({
  protocol: z.literal(SYNC_HOST_PROTOCOL_NAME),
  protocolVersion: z.number().int().positive(),
  hostId: z.string(),
  appVersion: z.string(),
  capabilities: z.array(SyncHostCapabilitySchema),
  encryption: z.object({
    payload: z.literal('none'),
    transport: z.literal('tls')
  })
})
export type SyncHostHandshake = z.infer<typeof SyncHostHandshakeSchema>

export const SyncHostSnapshotInfoSchema = z.object({
  fileName: z.string(),
  size: z.number().int().nonnegative(),
  sha256: z.string(),
  backupFormatVersion: z.number().int().nonnegative().nullable(),
  databaseEncrypted: z.boolean()
})
export type SyncHostSnapshotInfo = z.infer<typeof SyncHostSnapshotInfoSchema>

export const SyncHostStatusSchema = z.object({
  snapshot: SyncHostSnapshotInfoSchema.nullable(),
  serverTime: z.number().int().nonnegative(),
  preparing: z.boolean().default(false),
  preparationError: z.string().nullable().default(null)
})
export type SyncHostStatus = z.infer<typeof SyncHostStatusSchema>

export const SyncHostPairRequestSchema = z.object({
  code: z.string().min(1).max(256),
  deviceName: z.string().trim().min(1).max(SYNC_HOST_DEVICE_NAME_MAX_LENGTH),
  bidirectional: z.boolean().optional(),
  replicaId: z.uuid().optional()
})
export type SyncHostPairRequest = z.infer<typeof SyncHostPairRequestSchema>

export const SyncHostPairResponseSchema = z.object({
  deviceId: z.string(),
  deviceName: z.string(),
  token: z.string()
})
export type SyncHostPairResponse = z.infer<typeof SyncHostPairResponseSchema>

export const SyncHostDeviceViewSchema = z.object({
  deviceId: z.string(),
  name: z.string(),
  createdAt: z.number().int().nonnegative(),
  expiresAt: z.number().int().nonnegative().nullable(),
  lastSeenAt: z.number().int().nonnegative().nullable(),
  revoked: z.boolean(),
  writable: z.boolean(),
  requestedWrite: z.boolean()
})
export type SyncHostDeviceView = z.infer<typeof SyncHostDeviceViewSchema>

export const SyncHostAuditEntrySchema = z.object({
  at: z.number().int().nonnegative(),
  method: z.string(),
  path: z.string(),
  status: z.number().int(),
  bytes: z.number().int().nonnegative(),
  deviceId: z.string().nullable(),
  clientIp: z.string().nullable(),
  suppressed: z.number().int().nonnegative()
})
export type SyncHostAuditEntry = z.infer<typeof SyncHostAuditEntrySchema>
