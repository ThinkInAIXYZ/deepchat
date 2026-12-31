import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/computerUse.events'
import * as routes from '@shared/contracts/routes/computerUse.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import type { ComputerUsePreviewMode } from '@shared/types/computerUse'
import { getDeepchatBridge } from './core'

export function createComputerUseClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function setPreviewMode(sessionId: string, mode: ComputerUsePreviewMode) {
    return await bridge.invoke(routes.computerUseSetPreviewModeRoute.name, { sessionId, mode })
  }

  async function dismissPreview(sessionId: string, runId: string) {
    const result = await bridge.invoke(routes.computerUseDismissPreviewRoute.name, {
      sessionId,
      runId
    })
    return result.dismissed
  }

  function onPreviewFrame(
    listener: (
      payload: DeepchatEventPayload<typeof events.computerUsePreviewFrameEvent.name>
    ) => void
  ) {
    return bridge.on(events.computerUsePreviewFrameEvent.name, listener)
  }

  function onPreviewSurfaceChanged(
    listener: (
      payload: DeepchatEventPayload<typeof events.computerUsePreviewSurfaceChangedEvent.name>
    ) => void
  ) {
    return bridge.on(events.computerUsePreviewSurfaceChangedEvent.name, listener)
  }

  return {
    setPreviewMode,
    dismissPreview,
    onPreviewFrame,
    onPreviewSurfaceChanged
  }
}

export type ComputerUseClient = ReturnType<typeof createComputerUseClient>
