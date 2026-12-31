import type { SyncHostAuditEntry, SyncHostDeviceView } from '../syncHost'
import { defineRouteContract, type } from '../common'

export type SyncTunnelConfig = { mode: 'quick' | 'named' | 'external'; publicUrl: string }

export type SyncTunnelConfigInput = { mode: 'quick' | 'named' | 'external'; publicUrl?: string }

export type SyncTunnelStatus = {
  phase: 'stopped' | 'starting' | 'connected' | 'external' | 'failed'
  publicUrl: string
  error: string | null
}

type SyncHostStatusView = {
  enabled: boolean
  allowWrites: boolean
  running: boolean
  port: number | null
  hostId: string
  deviceCount: number
  hasSnapshot: boolean
  configuredPort: number
  publishedAt: number | null
  preparing: boolean
  tunnelConfig: SyncTunnelConfig
  hasTunnelToken: boolean
  tunnel: SyncTunnelStatus
}

type SyncHostStatusViewInput = {
  enabled: boolean
  allowWrites?: boolean
  running: boolean
  port: number | null
  hostId: string
  deviceCount: number
  hasSnapshot: boolean
  configuredPort: number
  publishedAt: number | null
  preparing?: boolean
  tunnelConfig?: SyncTunnelConfigInput
  hasTunnelToken?: boolean
  tunnel?: SyncTunnelStatus
}

type SyncHostPairingView = {
  code: string
  hostId: string
  expiresAt: number
}

export const syncHostGetStatusRoute = defineRouteContract({
  name: 'syncHost.getStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ status: SyncHostStatusView; pairing: SyncHostPairingView | null }>()
})

export const syncHostSetEnabledRoute = defineRouteContract({
  name: 'syncHost.setEnabled',
  input: type<{
    enabled: boolean
    port?: number
    consent?: boolean
    bidirectional?: boolean
    tunnel?: SyncTunnelConfigInput & { token?: string }
  }>(),
  output: type<{ status: SyncHostStatusView }>()
})

export const syncHostCreatePairingCodeRoute = defineRouteContract({
  name: 'syncHost.createPairingCode',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ pairing: SyncHostPairingView | null }>()
})

export const syncHostListDevicesRoute = defineRouteContract({
  name: 'syncHost.listDevices',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ devices: SyncHostDeviceView[] }>()
})

export const syncHostRevokeDeviceRoute = defineRouteContract({
  name: 'syncHost.revokeDevice',
  input: type<{ deviceId: string }>(),
  output: type<{ revoked: boolean }>()
})

export const syncHostRenameDeviceRoute = defineRouteContract({
  name: 'syncHost.renameDevice',
  input: type<{ deviceId: string; name: string }>(),
  output: type<{ renamed: boolean }>()
})

export const syncHostSetDeviceWritableRoute = defineRouteContract({
  name: 'syncHost.setDeviceWritable',
  input: type<{ deviceId: string; writable: boolean }>(),
  output: type<{ changed: boolean }>()
})

export const syncHostGetAuditRoute = defineRouteContract({
  name: 'syncHost.getAudit',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ entries: SyncHostAuditEntry[] }>()
})

export const syncHostPublishRoute = defineRouteContract({
  name: 'syncHost.publish',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ status: SyncHostStatusView }>()
})
