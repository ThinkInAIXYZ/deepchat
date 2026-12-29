import { type } from '../common'
import { defineRouteContract } from '../contract'
import {
  LOCAL_CONTROL_PROTOCOL_VERSION,
  LOCAL_CONTROL_SURFACE_VERSION,
  type LocalControlEffect,
  type LocalControlPrincipal,
  type LocalControlScope
} from '../localControl'

export type LocalControlTransport = 'rpc' | 'stream' | 'upload' | 'download'

export type LocalControlApprovalMode = 'never' | 'policy'

type LocalControlCallers = LocalControlPrincipal[]

export type CliCapability = {
  method: string
  possibleEffects: LocalControlEffect[]
  callers: LocalControlCallers
  scopes: LocalControlScope[]
  transport: LocalControlTransport
  approval: LocalControlApprovalMode
  maxBodyBytes: number
  timeoutMs: number
}

export const cliStatusRoute = defineRouteContract({
  name: 'cli.status',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    running: boolean
    pid: number
    startedAt: number
    uptimeMs: number
    endpointKind: 'unix' | 'pipe'
    activeConnections: number
    pendingRequests: number
  }>()
})

export const cliVersionRoute = defineRouteContract({
  name: 'cli.version',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    appVersion: string
    protocolVersion: typeof LOCAL_CONTROL_PROTOCOL_VERSION
    surfaceVersion: typeof LOCAL_CONTROL_SURFACE_VERSION
  }>()
})

export const cliCapabilitiesRoute = defineRouteContract({
  name: 'cli.capabilities',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    protocolVersion: typeof LOCAL_CONTROL_PROTOCOL_VERSION
    surfaceVersion: typeof LOCAL_CONTROL_SURFACE_VERSION
    capabilities: CliCapability[]
  }>()
})

export const cliDoctorRoute = defineRouteContract({
  name: 'cli.doctor',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    healthy: boolean
    checks: Array<{
      id: 'transport' | 'descriptor' | 'surface' | 'renderer'
      status: 'ok' | 'warning' | 'error'
      message: string
    }>
  }>()
})
