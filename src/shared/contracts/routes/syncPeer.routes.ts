import type { SyncAutomaticStatus } from '../syncReplica'
import { defineRouteContract, type } from '../common'

export type SyncPeerStatus = {
  automatic?: SyncAutomaticStatus
  paired: boolean
  requestedWrite: boolean
  hostUrl: string
  hostId: string
  deviceName: string
  phase:
    | 'idle'
    | 'pairing'
    | 'preparing'
    | 'downloading'
    | 'verifying'
    | 'importing'
    | 'completed'
    | 'cancelled'
    | 'failed'
  received: number
  total: number
  lastSuccessAt: number | null
  error: string | null
}

export const syncPeerGetStatusRoute = defineRouteContract({
  name: 'syncPeer.getStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<SyncPeerStatus>()
})

export const syncPeerPairRoute = defineRouteContract({
  name: 'syncPeer.pair',
  input: type<{
    hostUrl: string
    hostId: string
    code: string
    deviceName: string
    bidirectional?: boolean
  }>(),
  output: type<SyncPeerStatus>()
})

export const syncPeerPullRoute = defineRouteContract({
  name: 'syncPeer.pull',
  input: type<{ mode: 'increment' | 'overwrite'; confirmOverwrite?: boolean }>(),
  output: type<SyncPeerStatus>()
})

export const syncPeerCancelRoute = defineRouteContract({
  name: 'syncPeer.cancel',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<SyncPeerStatus>()
})

export const syncPeerForgetRoute = defineRouteContract({
  name: 'syncPeer.forget',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<SyncPeerStatus>()
})

export const syncPeerSetAutomaticRoute = defineRouteContract({
  name: 'syncPeer.setAutomatic',
  input: type<{ enabled: boolean }>(),
  output: type<SyncPeerStatus>()
})

export const syncPeerSyncNowRoute = defineRouteContract({
  name: 'syncPeer.syncNow',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<SyncPeerStatus>()
})
