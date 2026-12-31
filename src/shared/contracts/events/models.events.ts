import { type TimestampMs, defineEventContract, type } from '../common'
import type { ModelConfig } from '../domainSchemas'

export const modelsChangedEvent = defineEventContract({
  name: 'models.changed',
  payload: type<{
    reason:
      | 'provider-models'
      | 'custom-models'
      | 'provider-db-loaded'
      | 'provider-db-updated'
      | 'runtime-refresh'
      | 'agents'
    providerId?: string
    version: TimestampMs
  }>()
})

export const modelsStatusChangedEvent = defineEventContract({
  name: 'models.status.changed',
  payload: type<{
    providerId: string
    modelId: string
    enabled: boolean
    version: TimestampMs
  }>()
})

export const modelBatchStatusChangedEvent = defineEventContract({
  name: 'models.batch.status.changed',
  payload: type<{
    providerId: string
    updates: Array<{ modelId: string; enabled: boolean }>
    version: TimestampMs
  }>()
})

export const modelsConfigChangedEvent = defineEventContract({
  name: 'models.config.changed',
  payload: type<{
    changeType: 'updated' | 'reset' | 'imported'
    providerId?: string
    modelId?: string
    config?: ModelConfig
    overwrite?: boolean
    version: TimestampMs
  }>()
})
