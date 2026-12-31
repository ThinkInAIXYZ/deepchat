import { defineRouteContract, type JsonValue, type } from '../common'
import type {
  PluginActionResult,
  PluginInvokeActionRequest,
  PluginListItem
} from '@shared/types/plugin'

export const pluginsListRoute = defineRouteContract({
  name: 'plugins.list',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ plugins: PluginListItem[] }>()
})

export const pluginsGetRoute = defineRouteContract({
  name: 'plugins.get',
  input: type<{ pluginId: string }>(),
  output: type<{ plugin?: PluginListItem }>()
})

export const pluginsEnableRoute = defineRouteContract({
  name: 'plugins.enable',
  input: type<{ pluginId: string }>(),
  output: type<{ result: PluginActionResult }>()
})

export const pluginsDisableRoute = defineRouteContract({
  name: 'plugins.disable',
  input: type<{ pluginId: string }>(),
  output: type<{ result: PluginActionResult }>()
})

export const pluginsInvokeActionRoute = defineRouteContract({
  name: 'plugins.invokeAction',
  input: type<{
    pluginId: string
    actionId: string
    payload?: JsonValue
  }>(),
  output: type<{ result: PluginActionResult }>()
})

export type UserPluginSource =
  | {
      kind: 'git'
      url: string
      ref?: string
      subdirectory?: string
    }
  | {
      kind: 'zip'
      path: string
      subdirectory?: string
    }
  | {
      kind: 'directory'
      path: string
      subdirectory?: string
    }

export const pluginsInspectSourceRoute = defineRouteContract({
  name: 'plugins.inspectSource',
  input: type<{ source: UserPluginSource; requestId: string }>(),
  output: type<{
    prepared: import('@shared/types/userPlugin').PreparedUserPlugin
  }>()
})

export const pluginsInstallUserRoute = defineRouteContract({
  name: 'plugins.installUser',
  input: type<{
    operationId: string
    pluginId?: string
    selection: {
      skills: boolean
      hooks: boolean
      mcp: boolean
    }
  }>(),
  output: type<{ result: PluginActionResult }>()
})

export const pluginsUninstallUserRoute = defineRouteContract({
  name: 'plugins.uninstallUser',
  input: type<{ pluginId: string }>(),
  output: type<{ result: PluginActionResult }>()
})

export const pluginsDiscardPreparedRoute = defineRouteContract({
  name: 'plugins.discardPrepared',
  input: type<{ operationId: string }>(),
  output: type<Record<string, never>>()
})

export const pluginsConfigureMcpRoute = defineRouteContract({
  name: 'plugins.configureMcp',
  input: type<{
    pluginId: string
    serverName: string
    values: Record<string, string>
  }>(),
  output: type<{ result: PluginActionResult }>()
})

export const pluginsRetryHookRoute = defineRouteContract({
  name: 'plugins.retryHook',
  input: type<{ pluginId: string; invocationId: string }>(),
  output: type<Record<string, never>>()
})
