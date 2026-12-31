import { type TimestampMs, defineEventContract, type } from '../common'

type PreviewSurface = 'native-overlay' | 'renderer-canvas' | 'none'

export const computerUsePreviewFrameEvent = defineEventContract({
  name: 'computerUse.preview.frame',
  payload: type<{
    sessionId: string
    runId: string
    epoch: number
    sequence: number
    width: number
    height: number
    mimeType: 'image/jpeg'
    data: Uint8Array
    timestamp: TimestampMs
  }>()
})

export const computerUsePreviewSurfaceChangedEvent = defineEventContract({
  name: 'computerUse.preview.surface.changed',
  payload: type<{
    windowId: number
    sessionId: string
    runId: string
    epoch: number
    surface: PreviewSurface
    version: TimestampMs
  }>()
})
