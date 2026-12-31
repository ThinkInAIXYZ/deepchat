import { defineEventContract, type } from '../common'

type EmptyPayload = Record<string, never>

export const appRuntimeStartDeeplinkRequestedEvent = defineEventContract({
  name: 'appRuntime.startDeeplinkRequested',
  payload: type<{
    msg: string
    modelId?: string | null
    systemPrompt?: string
    mentions?: string[]
    autoSend?: boolean
  }>()
})

export const appRuntimeMcpInstallRequestedEvent = defineEventContract({
  name: 'appRuntime.mcpInstallRequested',
  payload: type<{ mcpConfig: string }>()
})

export const appRuntimeGuidedOnboardingStartRequestedEvent = defineEventContract({
  name: 'appRuntime.guidedOnboardingStartRequested',
  payload: type<EmptyPayload>()
})

export const appRuntimeGuidedOnboardingResumeRequestedEvent = defineEventContract({
  name: 'appRuntime.guidedOnboardingResumeRequested',
  payload: type<EmptyPayload>()
})

export const appRuntimeWindowFocusedEvent = defineEventContract({
  name: 'appRuntime.windowFocused',
  payload: type<{ windowId?: number }>()
})

export const appRuntimeWindowBlurredEvent = defineEventContract({
  name: 'appRuntime.windowBlurred',
  payload: type<{ windowId?: number }>()
})

export const appRuntimeShortcutRequestedEvent = defineEventContract({
  name: 'appRuntime.shortcutRequested',
  payload: type<{
    action:
      | 'zoomIn'
      | 'zoomOut'
      | 'zoomResume'
      | 'createNewConversation'
      | 'toggleSidebar'
      | 'toggleWorkspace'
      | 'toggleTerminal'
      | 'toggleSpotlight'
  }>()
})

export const appRuntimeSystemNotificationClickedEvent = defineEventContract({
  name: 'appRuntime.systemNotificationClicked',
  payload: type<{ payload: unknown }>()
})

export const appRuntimeAccessibilityChangedEvent = defineEventContract({
  name: 'appRuntime.accessibilityChanged',
  payload: type<{ enabled: boolean }>()
})
