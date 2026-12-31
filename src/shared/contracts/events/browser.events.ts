import { type TimestampMs, defineEventContract, type } from '../common'
import type { YoBrowserStatus } from '../domainSchemas'

type BrowserStatusChangeReason = 'created' | 'updated' | 'closed' | 'focused' | 'visibility'

export const browserOpenRequestedEvent = defineEventContract({
  name: 'browser.open.requested',
  payload: type<{
    sessionId: string
    windowId: number
    url: string
    source: 'agent' | 'user'
    runId?: string
    version: TimestampMs
  }>()
})

export const browserStatusChangedEvent = defineEventContract({
  name: 'browser.status.changed',
  payload: type<{
    sessionId: string
    reason: BrowserStatusChangeReason
    windowId?: number | null
    visible?: boolean
    status: YoBrowserStatus | null
    version: TimestampMs
  }>()
})

export const browserActivityChangedEvent = defineEventContract({
  name: 'browser.activity.changed',
  payload: type<{
    id: string
    sessionId: string
    windowId: number | null
    pageId?: string
    kind: 'navigation' | 'vision' | 'pointer' | 'scroll' | 'keyboard'
    action:
      | 'navigate'
      | 'reload'
      | 'screenshot'
      | 'dom'
      | 'runtime'
      | 'mouse_move'
      | 'mouse_click'
      | 'mouse_wheel'
      | 'key'
    phase: 'started' | 'completed' | 'failed'
    point?: { x: number; y: number }
    rect?: {
      x: number
      y: number
      width: number
      height: number
    }
    direction?: 'up' | 'down' | 'left' | 'right'
    timestamp: TimestampMs
  }>()
})

function normalizePreviewFrameData(value: unknown): Uint8Array {
  if (value instanceof Uint8Array) return value
  if (typeof value === 'string') {
    const b64 = value.includes(',') ? value.slice(value.indexOf(',') + 1) : value
    const binary = atob(b64)
    const bytes = new Uint8Array(binary.length)
    for (let i = 0; i < binary.length; i += 1) {
      bytes[i] = binary.charCodeAt(i)
    }
    return bytes
  }
  if (Array.isArray(value)) {
    return Uint8Array.from(value as number[])
  }
  if (
    value &&
    typeof value === 'object' &&
    'data' in value &&
    Array.isArray((value as { data: unknown }).data)
  ) {
    return Uint8Array.from((value as { data: number[] }).data)
  }
  return new Uint8Array(0)
}

export interface BrowserPreviewFramePayload {
  sessionId: string
  runId: string
  sequence: number
  width: number
  height: number
  mimeType: 'image/jpeg'
  data: Uint8Array
  timestamp: TimestampMs
}

export const browserPreviewFrameEvent = defineEventContract({
  name: 'browser.preview.frame',
  payload: type<BrowserPreviewFramePayload>(),
  transform: (raw: unknown): BrowserPreviewFramePayload => {
    const record = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>
    return {
      sessionId: String(record.sessionId ?? ''),
      runId: String(record.runId ?? ''),
      sequence: Number(record.sequence ?? 0),
      width: Number(record.width ?? 0),
      height: Number(record.height ?? 0),
      mimeType: 'image/jpeg',
      data: normalizePreviewFrameData(record.data),
      timestamp: Number(record.timestamp ?? 0)
    }
  }
})

export const browserPreviewActionEvent = defineEventContract({
  name: 'browser.preview.action',
  payload: type<{
    action: 'activate' | 'dismiss'
    windowId: number
    sessionId: string
    runId: string
  }>()
})

export const browserPreviewSurfaceChangedEvent = defineEventContract({
  name: 'browser.preview.surface.changed',
  payload: type<{
    windowId: number
    sessionId: string
    runId: string
    surface: 'native-overlay' | 'renderer-canvas' | 'none'
    version: TimestampMs
  }>()
})
