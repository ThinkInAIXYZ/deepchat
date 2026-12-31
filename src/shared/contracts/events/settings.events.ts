import type { AgentCommandShellConfig } from '../../commandShell'
import { type TimestampMs, defineEventContract, type } from '../common'
import type { SettingsKey, SettingsSnapshotValues } from '../routes/settings.routes'

type SettingsRouteName =
  | 'settings-overview'
  | 'settings-common'
  | 'settings-display'
  | 'settings-environments'
  | 'settings-provider'
  | 'settings-dashboard'
  | 'settings-mcp'
  | 'settings-ocr'
  | 'settings-toolchains'
  | 'settings-deepchat-agents'
  | 'settings-acp'
  | 'settings-remote'
  | 'settings-notifications-hooks'
  | 'settings-scheduled-tasks'
  | 'settings-plugins'
  | 'settings-prompt'
  | 'settings-memory'
  | 'settings-knowledge-base'
  | 'settings-database'
  | 'settings-shortcut'
  | 'settings-about'
  | 'settings-debug'

export type SettingsNavigationPayload = {
  routeName: SettingsRouteName
  params?: Record<string, string>
  section?: string
}

export const settingsChangedEvent = defineEventContract({
  name: 'settings.changed',
  payload: type<{
    changedKeys: SettingsKey[]
    version: TimestampMs
    values: Partial<SettingsSnapshotValues>
  }>()
})

export const settingsCommandShellChangedEvent = defineEventContract({
  name: 'settings.commandShell.changed',
  payload: type<{ config: AgentCommandShellConfig; version: TimestampMs }>()
})

export const settingsNavigateRequestedEvent = defineEventContract({
  name: 'settings.navigateRequested',
  payload: type<SettingsNavigationPayload>()
})

export const settingsProviderInstallRequestedEvent = defineEventContract({
  name: 'settings.providerInstallRequested',
  payload: type<Record<string, never>>()
})

export const settingsCheckForUpdatesRequestedEvent = defineEventContract({
  name: 'settings.checkForUpdatesRequested',
  payload: type<Record<string, never>>()
})
