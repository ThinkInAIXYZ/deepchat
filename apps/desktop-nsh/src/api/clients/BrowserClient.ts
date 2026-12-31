import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/browser.events'
import * as routes from '@shared/contracts/routes/browser.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import type { YoBrowserStatus } from '@shared/types/browser'
import type { YoBrowserActivityPayload } from '@shared/types/browser'
import { getDeepchatBridge } from './core'
import { getRuntimeWindowId, openRuntimeExternal } from './runtime'

export function createBrowserClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  function toSerializableBounds(bounds: { x: number; y: number; width: number; height: number }) {
    return {
      x: Number(bounds.x),
      y: Number(bounds.y),
      width: Number(bounds.width),
      height: Number(bounds.height)
    }
  }

  async function getStatus(sessionId: string) {
    const result = await bridge.invoke(routes.browserGetStatusRoute.name, { sessionId })
    return result.status
  }

  async function loadUrl(sessionId: string, url: string, timeoutMs?: number) {
    const result = await bridge.invoke(routes.browserLoadUrlRoute.name, {
      sessionId,
      url,
      timeoutMs
    })
    return result.status
  }

  async function focusContent(sessionId: string) {
    const result = await bridge.invoke(routes.browserFocusContentRoute.name, { sessionId })
    return result.focused
  }

  async function attachCurrentWindow(sessionId: string) {
    const result = await bridge.invoke(routes.browserAttachCurrentWindowRoute.name, { sessionId })
    return result.attached
  }

  async function updateCurrentWindowBounds(
    sessionId: string,
    bounds: {
      x: number
      y: number
      width: number
      height: number
    },
    visible: boolean
  ) {
    const result = await bridge.invoke(routes.browserUpdateCurrentWindowBoundsRoute.name, {
      sessionId,
      bounds: toSerializableBounds(bounds),
      visible
    })
    return result.updated
  }

  async function detach(sessionId: string) {
    const result = await bridge.invoke(routes.browserDetachRoute.name, { sessionId })
    return result.detached
  }

  async function setPreviewMode(
    sessionId: string,
    mode: 'capturing' | 'rendering' | 'stopped',
    runId?: string
  ) {
    return await bridge.invoke(routes.browserSetPreviewModeRoute.name, { sessionId, mode, runId })
  }

  async function dismissPreview(sessionId: string, runId: string) {
    const result = await bridge.invoke(routes.browserDismissPreviewRoute.name, { sessionId, runId })
    return result.dismissed
  }

  async function destroy(sessionId: string) {
    const result = await bridge.invoke(routes.browserDestroyRoute.name, { sessionId })
    return result.destroyed
  }

  async function goBack(sessionId: string) {
    const result = await bridge.invoke(routes.browserGoBackRoute.name, { sessionId })
    return result.status
  }

  async function goForward(sessionId: string) {
    const result = await bridge.invoke(routes.browserGoForwardRoute.name, { sessionId })
    return result.status
  }

  async function reload(sessionId: string) {
    const result = await bridge.invoke(routes.browserReloadRoute.name, { sessionId })
    return result.status
  }

  async function clearSandboxData() {
    const result = await bridge.invoke(routes.browserClearSandboxDataRoute.name, {})
    return result.cleared
  }

  async function scanImportSources() {
    return await bridge.invoke(routes.browserScanImportSourcesRoute.name, {})
  }

  async function previewImport(profileId: string) {
    return await bridge.invoke(routes.browserPreviewImportRoute.name, { profileId })
  }

  async function applyImport(token: string) {
    return await bridge.invoke(routes.browserApplyImportRoute.name, { token })
  }

  async function openExternal(url: string) {
    await openRuntimeExternal(url)
  }

  function onOpenRequested(
    listener: (payload: {
      sessionId: string
      windowId: number
      url: string
      source: 'agent' | 'user'
      runId?: string
      version: number
    }) => void
  ) {
    return bridge.on(events.browserOpenRequestedEvent.name, listener)
  }

  function onOpenRequestedForCurrentWindow(
    listener: (payload: {
      sessionId: string
      windowId: number
      url: string
      source: 'agent' | 'user'
      runId?: string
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

        cleanup = onOpenRequested((payload) => {
          if (currentWindowId != null && payload.windowId !== currentWindowId) {
            return
          }

          listener(payload)
        })
      })
      .catch((error) => {
        console.warn('[BrowserClient] Failed to resolve runtime window id:', error)
        if (!disposed) {
          cleanup = onOpenRequested(listener)
        }
      })

    return () => {
      disposed = true
      cleanup?.()
    }
  }

  function onStatusChanged(
    listener: (payload: {
      sessionId: string
      reason: 'created' | 'updated' | 'closed' | 'focused' | 'visibility'
      windowId?: number | null
      visible?: boolean
      status: YoBrowserStatus | null
      version: number
    }) => void
  ) {
    return bridge.on(events.browserStatusChangedEvent.name, listener)
  }

  function onActivityChanged(listener: (payload: YoBrowserActivityPayload) => void) {
    return bridge.on(events.browserActivityChangedEvent.name, listener)
  }

  function onPreviewFrame(
    listener: (payload: DeepchatEventPayload<typeof events.browserPreviewFrameEvent.name>) => void
  ) {
    return bridge.on(events.browserPreviewFrameEvent.name, listener)
  }

  function onPreviewAction(
    listener: (payload: DeepchatEventPayload<typeof events.browserPreviewActionEvent.name>) => void
  ) {
    return bridge.on(events.browserPreviewActionEvent.name, listener)
  }

  function onPreviewSurfaceChanged(
    listener: (
      payload: DeepchatEventPayload<typeof events.browserPreviewSurfaceChangedEvent.name>
    ) => void
  ) {
    return bridge.on(events.browserPreviewSurfaceChangedEvent.name, listener)
  }

  return {
    getStatus,
    loadUrl,
    attachCurrentWindow,
    focusContent,
    updateCurrentWindowBounds,
    detach,
    setPreviewMode,
    dismissPreview,
    destroy,
    goBack,
    goForward,
    reload,
    clearSandboxData,
    scanImportSources,
    previewImport,
    applyImport,
    openExternal,
    onOpenRequested,
    onOpenRequestedForCurrentWindow,
    onStatusChanged,
    onActivityChanged,
    onPreviewFrame,
    onPreviewAction,
    onPreviewSurfaceChanged
  }
}

export type BrowserClient = ReturnType<typeof createBrowserClient>
