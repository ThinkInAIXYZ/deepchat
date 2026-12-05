import type { ObjectDirective } from 'vue'

export function measureMessageRows(
  onMeasure: (payload: { messageId: string; height: number }) => void,
  onRemove: (key: string) => void
): ObjectDirective<HTMLElement, string> {
  const cleanup = new WeakMap<HTMLElement, () => void>()
  return {
    mounted(row, { value: messageId }) {
      let active = true
      let lastHeight = 0
      let frame: number | undefined
      let retry: number | undefined

      const schedule = () => {
        if (!active || frame !== undefined) return
        frame = window.requestAnimationFrame(() => {
          frame = undefined
          if (row.closest('.dc-list-scrolling')) {
            if (retry === undefined) {
              retry = window.setTimeout(() => {
                retry = undefined
                schedule()
              }, 160)
            }
            return
          }
          if (!messageId) return
          const height = row.offsetHeight
          if (height <= 0 || Math.abs(height - lastHeight) < 4) return
          lastHeight = height
          onMeasure({ messageId, height })
        })
      }

      const observer =
        typeof ResizeObserver === 'undefined' ? undefined : new ResizeObserver(schedule)
      schedule()
      observer?.observe(row)
      cleanup.set(row, () => {
        active = false
        observer?.disconnect()
        if (frame !== undefined) window.cancelAnimationFrame(frame)
        if (retry !== undefined) window.clearTimeout(retry)
      })
    },
    beforeUnmount(row, { value: key }) {
      cleanup.get(row)?.()
      cleanup.delete(row)
      onRemove(key)
    }
  }
}
