import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/debug.routes'
import type { SplashDebugMode } from '@shared/contracts/splash'
import { getDeepchatBridge } from './core'

export function createDebugClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function createMockChatSession() {
    return await bridge.invoke(routes.debugCreateMockChatSessionRoute.name, {})
  }

  async function showSplashScenario(mode: SplashDebugMode) {
    return await bridge.invoke(routes.debugShowSplashScenarioRoute.name, { mode })
  }

  async function closeSplashScenario() {
    return await bridge.invoke(routes.debugCloseSplashScenarioRoute.name, {})
  }

  return {
    createMockChatSession,
    showSplashScenario,
    closeSplashScenario
  }
}

export type DebugClient = ReturnType<typeof createDebugClient>
