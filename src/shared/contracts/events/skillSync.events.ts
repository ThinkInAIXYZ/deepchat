import { type TimestampMs, defineEventContract, type } from '../common'
import type {
  SkillSyncNewDiscovery,
  SkillSyncNewDiscoveryInput,
  SkillSyncScanResult,
  SkillSyncScanResultInput
} from '../domainSchemas'

export const skillSyncDiscoveriesChangedEvent = defineEventContract({
  name: 'skillSync.discoveries.changed',
  payload: type<{ discoveries: SkillSyncNewDiscovery[]; version: TimestampMs }>()
})

export const skillSyncScanStartedEvent = defineEventContract({
  name: 'skillSync.scan.started',
  payload: type<{ version: TimestampMs }>()
})

export const skillSyncScanCompletedEvent = defineEventContract({
  name: 'skillSync.scan.completed',
  payload: type<{ results: SkillSyncScanResult[]; version: TimestampMs }>()
})
