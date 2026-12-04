import { describe, expect, it, vi } from 'vitest'
import { pluginsDisableRoute } from '@shared/contracts/routes'
import type { PluginServicePort, PluginSettingsWindowPort } from '@/plugin'
import { createPluginRoutes } from '@/plugin/routes'
import { createRendererRouteContext, type RouteContext } from '@/routes/routeRegistry'

const actionResult = { ok: true }

function setup(ownerPluginId: string | null) {
  const pluginService = {
    enablePlugin: vi.fn().mockResolvedValue(actionResult),
    disablePlugin: vi.fn().mockResolvedValue(actionResult),
    invokeAction: vi.fn().mockResolvedValue(actionResult),
    getPlugin: vi.fn().mockResolvedValue({ id: 'plugin-a' })
  }
  const settingsWindow: PluginSettingsWindowPort = {
    open: async () => {},
    close: () => {},
    closeAll: () => {},
    getPluginIdForWebContents: () => ownerPluginId
  }
  const routes = createPluginRoutes(pluginService as unknown as PluginServicePort, settingsWindow)
  return { pluginService, routes }
}

const pluginWindowContext = (): RouteContext => createRendererRouteContext(42, 7)

describe('createPluginRoutes settings-window ownership', () => {
  it('rejects disable for another plugin from a plugin settings window', async () => {
    const { pluginService, routes } = setup('plugin-a')
    const handler = routes.get(pluginsDisableRoute.name)

    await expect(handler?.({ pluginId: 'plugin-b' }, pluginWindowContext())).rejects.toThrow(
      /cannot control plugin/
    )
    expect(pluginService.disablePlugin).not.toHaveBeenCalled()
  })
})
