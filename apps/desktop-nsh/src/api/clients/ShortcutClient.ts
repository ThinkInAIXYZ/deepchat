import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/shortcut.routes'
import { getDeepchatBridge } from './core'

export function createShortcutClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function registerShortcuts() {
    const result = await bridge.invoke(routes.shortcutRegisterRoute.name, {})
    return result.registered
  }

  async function unregisterShortcuts() {
    const result = await bridge.invoke(routes.shortcutUnregisterRoute.name, {})
    return result.unregistered
  }

  async function destroy() {
    const result = await bridge.invoke(routes.shortcutDestroyRoute.name, {})
    return result.destroyed
  }

  return {
    registerShortcuts,
    unregisterShortcuts,
    destroy
  }
}

export type ShortcutClient = ReturnType<typeof createShortcutClient>
