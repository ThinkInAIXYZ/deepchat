import { defineRouteContract, type } from '../common'
import type { WindowState } from '../domainSchemas'

type ProviderInstallPreview =
  | {
      kind: 'builtin'
      id: string
      baseUrl: string
      apiKey: string
      maskedApiKey: string
      iconModelId: string
      willOverwrite: boolean
    }
  | {
      kind: 'custom'
      name: string
      type: string
      baseUrl: string
      apiKey: string
      maskedApiKey: string
      iconModelId: string
    }

export const windowGetCurrentStateRoute = defineRouteContract({
  name: 'window.getCurrentState',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ state: WindowState }>()
})

export const windowGetRuntimeIdentityRoute = defineRouteContract({
  name: 'window.getRuntimeIdentity',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ windowId: number | null; webContentsId: number }>()
})

export const windowMinimizeCurrentRoute = defineRouteContract({
  name: 'window.minimizeCurrent',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ state: WindowState }>()
})

export const windowToggleMaximizeCurrentRoute = defineRouteContract({
  name: 'window.toggleMaximizeCurrent',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ state: WindowState }>()
})

export const windowCloseCurrentRoute = defineRouteContract({
  name: 'window.closeCurrent',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ closed: boolean }>()
})

export const windowPreviewFileRoute = defineRouteContract({
  name: 'window.previewFile',
  input: type<{ filePath: string }>(),
  output: type<{ previewed: boolean }>()
})

export const windowCloseSettingsRoute = defineRouteContract({
  name: 'window.closeSettings',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ closed: boolean }>()
})

export const windowFocusMainRoute = defineRouteContract({
  name: 'window.focusMain',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ focused: boolean }>()
})

export const windowNotifySettingsReadyRoute = defineRouteContract({
  name: 'window.notifySettingsReady',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ notified: true }>()
})

export const windowConsumePendingSettingsProviderInstallRoute = defineRouteContract({
  name: 'window.consumePendingSettingsProviderInstall',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ preview: ProviderInstallPreview | null }>()
})

export const windowRequeuePendingSettingsProviderInstallRoute = defineRouteContract({
  name: 'window.requeuePendingSettingsProviderInstall',
  input: type<{ preview: ProviderInstallPreview }>(),
  output: type<{ queued: boolean }>()
})

export const windowStartGuidedOnboardingRoute = defineRouteContract({
  name: 'window.startGuidedOnboarding',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ started: boolean; focused: boolean }>()
})

export const windowResumeGuidedOnboardingRoute = defineRouteContract({
  name: 'window.resumeGuidedOnboarding',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ requested: boolean; focused: boolean }>()
})
