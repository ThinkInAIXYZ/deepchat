import { type TimestampMs, defineEventContract, type } from '../common'
import type { AcpDebugEventEntry } from '../domainSchemas'

export const providersChangedEvent = defineEventContract({
  name: 'providers.changed',
  payload: type<{
    reason:
      | 'providers'
      | 'provider-atomic-update'
      | 'provider-batch-update'
      | 'provider-db-loaded'
      | 'provider-db-updated'
    providerIds?: string[]
    version: TimestampMs
  }>()
})

export const providersCatalogChangedEvent = defineEventContract({
  name: 'providers.catalog.changed',
  payload: type<{
    providerId: string
    revision: number
    status: 'unknown' | 'fresh' | 'stale' | 'refreshing' | 'error'
    reason: 'user' | 'stale' | 'config' | 'provider-db' | 'sync' | 'external-write' | 'acp'
    changed: boolean
    added?: string[]
    removed?: string[]
    updated?: string[]
    errorCode?:
      | 'auth'
      | 'forbidden'
      | 'not-found'
      | 'timeout'
      | 'network'
      | 'http'
      | 'invalid-response'
      | 'unknown'
      | null
    version: TimestampMs
  }>()
})

type ProviderRateLimitConfig = { enabled: boolean; qpsLimit: number }

export const providersRateLimitConfigUpdatedEvent = defineEventContract({
  name: 'providers.rateLimit.configUpdated',
  payload: type<{
    providerId: string
    config: ProviderRateLimitConfig
    version: TimestampMs
  }>()
})

export const providersRateLimitRequestQueuedEvent = defineEventContract({
  name: 'providers.rateLimit.requestQueued',
  payload: type<{
    providerId: string
    queueLength: number
    requestId: string
    version: TimestampMs
  }>()
})

export const providersRateLimitRequestExecutedEvent = defineEventContract({
  name: 'providers.rateLimit.requestExecuted',
  payload: type<{
    providerId: string
    timestamp: TimestampMs
    currentQps: number
    version: TimestampMs
  }>()
})

export const providersAcpDebugEvent = defineEventContract({
  name: 'providers.acp.debug.event',
  payload: type<{
    requestId: string
    webContentsId?: number
    agentId: string
    event: AcpDebugEventEntry
    version: TimestampMs
  }>()
})
