import { SPLASH_DEBUG_MODES } from '../splash'
import { defineRouteContract, type } from '../common'

export const debugShowSplashScenarioRoute = defineRouteContract({
  name: 'debug.showSplashScenario',
  input: type<{ mode: (typeof SPLASH_DEBUG_MODES)[number] }>(),
  output: type<{ shown: boolean }>()
})

export const debugCloseSplashScenarioRoute = defineRouteContract({
  name: 'debug.closeSplashScenario',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ closed: boolean }>()
})

export const debugCreateMockChatSessionRoute = defineRouteContract({
  name: 'debug.createMockChatSession',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    created: boolean
    sessionId: string | null
    title: string | null
    messageCount: number
  }>()
})
