import type { MessageLayoutEntry } from '@/composables/message/useMessageWindow'

export type MinimapTick = {
  id: string
  top: number
  height: number
}

export type MinimapViewportWindow = {
  top: number
  height: number
}

export function buildMinimapTicks(input: {
  entries: readonly MessageLayoutEntry[]
  totalHeight: number
}): MinimapTick[] {
  const total = input.totalHeight
  if (!(total > 0) || input.entries.length === 0) return []

  return input.entries.map((entry) => ({
    id: entry.id,
    top: clampFraction(entry.top / total),
    height: clampFraction((entry.bottom - entry.top) / total)
  }))
}

export function buildMinimapViewportWindow(input: {
  viewportTop: number
  viewportHeight: number
  totalHeight: number
}): MinimapViewportWindow | null {
  const total = input.totalHeight
  if (!(total > 0) || !(input.viewportHeight > 0)) return null

  const top = clampFraction(input.viewportTop / total)
  return {
    top,
    height: clampFraction(Math.min(input.viewportHeight / total, 1 - top))
  }
}

export function resolveRailScrollTop(input: {
  index: number
  pitch: number
  scrollTop: number
  railHeight: number
}): number | null {
  if (!(input.railHeight > 0) || input.index < 0) return null

  const top = input.index * input.pitch
  if (top < input.scrollTop) return top

  const bottom = top + input.pitch
  if (bottom > input.scrollTop + input.railHeight) {
    return Math.max(bottom - input.railHeight, 0)
  }

  return null
}

export function findMinimapTickIndexAt(
  ticks: readonly MinimapTick[],
  window: MinimapViewportWindow | null
): number | null {
  if (!window || ticks.length === 0) return null

  let low = 0
  let high = ticks.length
  while (low < high) {
    const middle = Math.floor((low + high) / 2)
    if (ticks[middle].top + ticks[middle].height > window.top) {
      high = middle
    } else {
      low = middle + 1
    }
  }

  return low >= ticks.length ? ticks.length - 1 : low
}

function clampFraction(value: number): number {
  if (!Number.isFinite(value)) return 0
  return Number(Math.min(Math.max(value, 0), 1).toFixed(6))
}
