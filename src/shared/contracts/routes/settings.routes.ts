import type {
  AgentCommandShellConfig,
  GitBashAvailability,
  WslAvailability
} from '../../commandShell'
import {
  type TimestampMs,
  defineRouteContract,
  type,
  type RouteContractInput,
  type RouteContractOutput
} from '../common'

export const SETTINGS_KEYS = [
  'fontSizeLevel',
  'fontFamily',
  'codeFontFamily',
  'autoScrollEnabled',
  'autoCompactionEnabled',
  'autoCompactionTriggerThreshold',
  'autoCompactionRetainRecentPairs',
  'contentProtectionEnabled',
  'privacyModeEnabled',
  'notificationsEnabled',
  'launchAtLoginEnabled',
  'traceDebugEnabled',
  'copyWithCotEnabled',
  'loggingEnabled',
  'ocrAutoExtractForNonVisionModels',
  'ocrBackend'
] as const

export type SettingsKey = (typeof SETTINGS_KEYS)[number]

export type SettingsSnapshotValues = {
  fontSizeLevel: number
  fontFamily: string
  codeFontFamily: string
  autoScrollEnabled: boolean
  autoCompactionEnabled: boolean
  autoCompactionTriggerThreshold: number
  autoCompactionRetainRecentPairs: number
  contentProtectionEnabled: boolean
  privacyModeEnabled: boolean
  notificationsEnabled: boolean
  launchAtLoginEnabled: boolean
  traceDebugEnabled: boolean
  copyWithCotEnabled: boolean
  loggingEnabled: boolean
  ocrAutoExtractForNonVisionModels: boolean
  ocrBackend: 'auto' | 'cpu'
}

export type SettingsChange =
  | { key: 'fontSizeLevel'; value: number }
  | { key: 'fontFamily'; value: string }
  | { key: 'codeFontFamily'; value: string }
  | { key: 'autoScrollEnabled'; value: boolean }
  | { key: 'autoCompactionEnabled'; value: boolean }
  | { key: 'autoCompactionTriggerThreshold'; value: number }
  | { key: 'autoCompactionRetainRecentPairs'; value: number }
  | { key: 'contentProtectionEnabled'; value: boolean }
  | { key: 'privacyModeEnabled'; value: boolean }
  | { key: 'notificationsEnabled'; value: boolean }
  | { key: 'launchAtLoginEnabled'; value: boolean }
  | { key: 'traceDebugEnabled'; value: boolean }
  | { key: 'copyWithCotEnabled'; value: boolean }
  | { key: 'loggingEnabled'; value: boolean }
  | { key: 'ocrAutoExtractForNonVisionModels'; value: boolean }
  | { key: 'ocrBackend'; value: 'auto' | 'cpu' }

export const settingsGetSnapshotRoute = defineRouteContract({
  name: 'settings.getSnapshot',
  acceptsEmptyInput: true,
  input: type<{ keys?: SettingsKey[] }>(),
  output: type<{ version: TimestampMs; values: Partial<SettingsSnapshotValues> }>()
})

export const settingsListSystemFontsRoute = defineRouteContract({
  name: 'settings.listSystemFonts',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ fonts: string[] }>()
})

export const settingsGetCommandShellRoute = defineRouteContract({
  name: 'settings.commandShell.get',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ config: AgentCommandShellConfig }>()
})

export const settingsUpdateCommandShellRoute = defineRouteContract({
  name: 'settings.commandShell.update',
  input: type<{ config: AgentCommandShellConfig }>(),
  output: type<{ config: AgentCommandShellConfig }>()
})

export const settingsCheckCommandShellRoute = defineRouteContract({
  name: 'settings.commandShell.check',
  acceptsEmptyInput: true,
  input: type<{ forceRefresh?: boolean }>(),
  output: type<{ gitBash: GitBashAvailability; wsl: WslAvailability }>()
})

export const settingsUpdateRoute = defineRouteContract({
  name: 'settings.update',
  input: type<{ changes: SettingsChange[] }>(),
  output: type<{
    version: TimestampMs
    changedKeys: SettingsKey[]
    values: Partial<SettingsSnapshotValues>
  }>()
})

export const settingsGetPublicRoute = defineRouteContract({
  name: 'settings.getPublic',
  acceptsEmptyInput: true,
  input: type<RouteContractInput<typeof settingsGetSnapshotRoute>>(),
  output: type<RouteContractOutput<typeof settingsGetSnapshotRoute>>()
})

export const settingsUpdatePublicRoute = defineRouteContract({
  name: 'settings.updatePublic',
  input: type<{ changes: SettingsChange[] }>(),
  output: type<RouteContractOutput<typeof settingsUpdateRoute>>()
})

export type SettingsActivityCategory =
  | 'provider'
  | 'model'
  | 'mcp'
  | 'data'
  | 'privacy'
  | 'appearance'
  | 'agent'
  | 'knowledge'
  | 'prompt'
  | 'shortcut'
  | 'system'

export type SettingsActivityAction =
  | 'created'
  | 'updated'
  | 'enabled'
  | 'disabled'
  | 'verified'
  | 'refreshed'
  | 'backup_created'
  | 'imported'
  | 'reset'
  | 'repaired'
  | 'cleared'
  | 'removed'

export type SettingsActivityRecord = {
  id: string
  category: SettingsActivityCategory
  action: SettingsActivityAction
  targetType: string
  targetId: string | null
  targetLabel: string
  routeName: string | null
  routeParams: Record<string, string>
  summaryKey: string
  summaryParams: Record<string, string | number | boolean>
  createdAt: TimestampMs
}

export type SettingsActivityInput = Partial<Omit<SettingsActivityRecord, 'id' | 'createdAt'>>

export const settingsActivityListRoute = defineRouteContract({
  name: 'settings.activity.list',
  acceptsEmptyInput: true,
  input: type<{ limit?: number }>(),
  output: type<{ activities: SettingsActivityRecord[] }>()
})
