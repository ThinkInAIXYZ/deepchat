import { defineRouteContract, type } from '../common'

export type SettingsRouteName =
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

export const systemOpenSettingsRoute = defineRouteContract({
  name: 'system.openSettings',
  acceptsEmptyInput: true,
  input: type<{
    routeName?: SettingsRouteName
    params?: Record<string, string>
    section?: string
  }>(),
  output: type<{ windowId: number | null }>()
})
