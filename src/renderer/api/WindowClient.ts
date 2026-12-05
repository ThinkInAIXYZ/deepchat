import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as settingsEvents from '@shared/contracts/events/settings.events'
import * as windowEvents from '@shared/contracts/events/window.events'
import * as routes from '@shared/contracts/routes/window.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import type { ProviderInstallPreview } from '@shared/providerDeeplink'
import { getDeepchatBridge } from './core'
import { getRuntimeWindowId } from './runtime'

export function createWindowClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getCurrentState() {
    const result = await bridge.invoke(routes.windowGetCurrentStateRoute.name, {})
    return result.state
  }

  async function minimizeCurrent() {
    const result = await bridge.invoke(routes.windowMinimizeCurrentRoute.name, {})
    return result.state
  }

  async function toggleMaximizeCurrent() {
    const result = await bridge.invoke(routes.windowToggleMaximizeCurrentRoute.name, {})
    return result.state
  }

  async function closeCurrent() {
    return await bridge.invoke(routes.windowCloseCurrentRoute.name, {})
  }

  async function closeFloatingCurrent() {
    return await bridge.invoke(routes.windowCloseFloatingCurrentRoute.name, {})
  }

  async function previewFile(filePath: string) {
    return await bridge.invoke(routes.windowPreviewFileRoute.name, { filePath })
  }

  async function closeSettings() {
    const result = await bridge.invoke(routes.windowCloseSettingsRoute.name, {})
    return result.closed
  }

  async function focusMainWindow() {
    const result = await bridge.invoke(routes.windowFocusMainRoute.name, {})
    return result.focused
  }

  async function notifySettingsReady() {
    const result = await bridge.invoke(routes.windowNotifySettingsReadyRoute.name, {})
    return result.notified
  }

  async function consumePendingSettingsProviderInstall() {
    const result = await bridge.invoke(
      routes.windowConsumePendingSettingsProviderInstallRoute.name,
      {}
    )
    return result.preview as ProviderInstallPreview | null
  }

  async function requeuePendingSettingsProviderInstall(preview: ProviderInstallPreview) {
    const result = await bridge.invoke(
      routes.windowRequeuePendingSettingsProviderInstallRoute.name,
      {
        preview
      }
    )
    return result.queued
  }

  async function startGuidedOnboarding() {
    return await bridge.invoke(routes.windowStartGuidedOnboardingRoute.name, {})
  }

  async function resumeGuidedOnboarding() {
    return await bridge.invoke(routes.windowResumeGuidedOnboardingRoute.name, {})
  }

  function onStateChanged(
    listener: (payload: {
      windowId: number | null
      exists: boolean
      isMaximized: boolean
      isFullScreen: boolean
      isFocused: boolean
      version: number
    }) => void
  ) {
    return bridge.on(windowEvents.windowStateChangedEvent.name, listener)
  }

  function onCurrentStateChanged(
    listener: (payload: {
      windowId: number | null
      exists: boolean
      isMaximized: boolean
      isFullScreen: boolean
      isFocused: boolean
      version: number
    }) => void
  ) {
    let disposed = false
    let cleanup: (() => void) | null = null

    void getRuntimeWindowId()
      .then((currentWindowId) => {
        if (disposed) {
          return
        }

        cleanup = onStateChanged((payload) => {
          if (currentWindowId != null && payload.windowId !== currentWindowId) {
            return
          }

          listener(payload)
        })
      })
      .catch((error) => {
        console.warn('[WindowClient] Failed to resolve runtime window id:', error)
        if (!disposed) {
          cleanup = onStateChanged(listener)
        }
      })

    return () => {
      disposed = true
      cleanup?.()
    }
  }

  function onSettingsNavigate(
    listener: (
      payload: DeepchatEventPayload<typeof settingsEvents.settingsNavigateRequestedEvent.name>
    ) => void
  ) {
    return bridge.on(settingsEvents.settingsNavigateRequestedEvent.name, listener)
  }

  function onSettingsProviderInstall(
    listener: (
      payload: DeepchatEventPayload<
        typeof settingsEvents.settingsProviderInstallRequestedEvent.name
      >
    ) => void
  ) {
    return bridge.on(settingsEvents.settingsProviderInstallRequestedEvent.name, listener)
  }

  function onSettingsCheckForUpdates(
    listener: (
      payload: DeepchatEventPayload<
        typeof settingsEvents.settingsCheckForUpdatesRequestedEvent.name
      >
    ) => void
  ) {
    return bridge.on(settingsEvents.settingsCheckForUpdatesRequestedEvent.name, listener)
  }

  return {
    getCurrentState,
    minimizeCurrent,
    toggleMaximizeCurrent,
    closeCurrent,
    closeFloatingCurrent,
    previewFile,
    closeSettings,
    focusMainWindow,
    notifySettingsReady,
    consumePendingSettingsProviderInstall,
    requeuePendingSettingsProviderInstall,
    startGuidedOnboarding,
    resumeGuidedOnboarding,
    onStateChanged,
    onCurrentStateChanged,
    onSettingsNavigate,
    onSettingsProviderInstall,
    onSettingsCheckForUpdates
  }
}

export type WindowClient = ReturnType<typeof createWindowClient>
