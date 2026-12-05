import type { UserPluginSource, UserPluginInstallInput } from '@shared/types/userPlugin'
import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/plugins.routes'
import type { PluginInvokeActionRequest } from '@shared/types/plugin'
import { getDeepchatBridge } from './core'

export function createPluginClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function listPlugins() {
    const result = await bridge.invoke(routes.pluginsListRoute.name, {})
    return result.plugins
  }

  async function getPlugin(pluginId: string) {
    const result = await bridge.invoke(routes.pluginsGetRoute.name, { pluginId })
    return result.plugin
  }

  async function enablePlugin(pluginId: string) {
    const result = await bridge.invoke(routes.pluginsEnableRoute.name, { pluginId })
    return result.result
  }

  async function disablePlugin(pluginId: string) {
    const result = await bridge.invoke(routes.pluginsDisableRoute.name, { pluginId })
    return result.result
  }

  async function invokeAction(input: PluginInvokeActionRequest) {
    const result = await bridge.invoke(routes.pluginsInvokeActionRoute.name, input)
    return result.result
  }

  return {
    inspectSource: async (source: UserPluginSource, requestId: string) =>
      (await bridge.invoke(routes.pluginsInspectSourceRoute.name, { source, requestId })).prepared,
    installUserPlugin: async (input: UserPluginInstallInput) =>
      (await bridge.invoke(routes.pluginsInstallUserRoute.name, input)).result,
    uninstallUserPlugin: async (pluginId: string) =>
      (await bridge.invoke(routes.pluginsUninstallUserRoute.name, { pluginId })).result,
    discardPrepared: async (operationId: string) => {
      await bridge.invoke(routes.pluginsDiscardPreparedRoute.name, { operationId })
    },
    configureMcp: async (pluginId: string, serverName: string, values: Record<string, string>) =>
      (await bridge.invoke(routes.pluginsConfigureMcpRoute.name, { pluginId, serverName, values }))
        .result,
    retryHook: async (pluginId: string, invocationId: string) => {
      await bridge.invoke(routes.pluginsRetryHookRoute.name, { pluginId, invocationId })
    },
    listPlugins,
    getPlugin,
    enablePlugin,
    disablePlugin,
    invokeAction
  }
}

export type PluginClient = ReturnType<typeof createPluginClient>
