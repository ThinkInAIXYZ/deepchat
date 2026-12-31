import { defineRouteContract, type } from '../common'
import type {
  SkillSyncExternalToolConfig,
  SkillSyncNewDiscovery,
  SkillSyncNewDiscoveryInput,
  SkillSyncScanResult,
  SkillSyncScanResultInput
} from '../domainSchemas'

export const skillSyncScanExternalToolsRoute = defineRouteContract({
  name: 'skillSync.scanExternalTools',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ results: SkillSyncScanResult[] }>()
})

export const skillSyncGetNewDiscoveriesRoute = defineRouteContract({
  name: 'skillSync.getNewDiscoveries',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ discoveries: SkillSyncNewDiscovery[] }>()
})

export const skillSyncAcknowledgeDiscoveriesRoute = defineRouteContract({
  name: 'skillSync.acknowledgeDiscoveries',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ acknowledged: boolean }>()
})

export const skillSyncGetRegisteredToolsRoute = defineRouteContract({
  name: 'skillSync.getRegisteredTools',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ tools: SkillSyncExternalToolConfig[] }>()
})
