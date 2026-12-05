import { ref, type Ref } from 'vue'

type GestureKind = 'wheel' | 'touch' | 'pointer' | 'keyboard'

type UseListGesturesOptions = {
  viewport: Ref<HTMLElement | null>
  scrollIdleMs: number
  topHistoryThreshold: number
  onGestureStart: (kind: GestureKind) => void
  onGestureEnd: () => void
  onScrollingStart: () => void
  onScrollingSettled: () => void
  onIdleHistoryLoad: () => void
}

export function useListGestures(options: UseListGesturesOptions) {
  const { viewport, scrollIdleMs, topHistoryThreshold } = options

  const isListScrolling = ref(false)

  let scrollIdleTimer: number | null = null
  let isListGestureActive = false
  let pendingHistoryLoadAtIdle = false
  let hasUpwardPaginationIntent = false
  let lastGestureClientY: number | null = null

  function finishListScrollingNow(): void {
    isListScrolling.value = false
    options.onGestureEnd()
    options.onScrollingSettled()
    if (pendingHistoryLoadAtIdle) {
      pendingHistoryLoadAtIdle = false
      options.onIdleHistoryLoad()
    }
  }

  function finishListScrollingAfterIdle(delay = scrollIdleMs): void {
    if (scrollIdleTimer !== null) {
      window.clearTimeout(scrollIdleTimer)
      scrollIdleTimer = null
    }
    if (delay <= 0 && !isListGestureActive) {
      finishListScrollingNow()
      return
    }
    scrollIdleTimer = window.setTimeout(() => {
      scrollIdleTimer = null
      if (isListGestureActive) {
        finishListScrollingAfterIdle()
        return
      }
      finishListScrollingNow()
    }, delay)
  }

  function markListScrolling(): void {
    if (!isListScrolling.value) {
      isListScrolling.value = true
      options.onScrollingStart()
    }

    if (isListGestureActive) {
      if (scrollIdleTimer !== null) {
        window.clearTimeout(scrollIdleTimer)
        scrollIdleTimer = null
      }
      return
    }

    finishListScrollingAfterIdle()
  }

  function beginListGesture(kind: 'touch' | 'pointer', clientY?: number): void {
    options.onGestureStart(kind)
    isListGestureActive = true
    lastGestureClientY = clientY ?? null
    markListScrolling()
  }

  function updateUpwardPaginationIntent(isUpward: boolean): void {
    hasUpwardPaginationIntent = isUpward
    if (!isUpward) {
      pendingHistoryLoadAtIdle = false
      return
    }

    if ((viewport.value?.scrollTop ?? Number.POSITIVE_INFINITY) <= topHistoryThreshold) {
      pendingHistoryLoadAtIdle = true
    }
  }

  function endListGesture(): void {
    if (!isListGestureActive) {
      lastGestureClientY = null
      return
    }
    isListGestureActive = false
    lastGestureClientY = null
    finishListScrollingAfterIdle(0)
  }

  function onListTouchStart(event: TouchEvent): void {
    lastGestureClientY = event.touches[0]?.clientY ?? null
  }

  function onListTouchMove(event: TouchEvent): void {
    const clientY = event.touches[0]?.clientY
    if (clientY !== undefined && lastGestureClientY !== null) {
      updateUpwardPaginationIntent(clientY > lastGestureClientY)
    }
    if (!isListGestureActive) {
      beginListGesture('touch', clientY)
      return
    }
    lastGestureClientY = clientY ?? lastGestureClientY
    markListScrolling()
  }

  function onListTouchEnd(): void {
    if (!isListGestureActive) {
      lastGestureClientY = null
      return
    }
    isListGestureActive = false
    lastGestureClientY = null
    finishListScrollingAfterIdle()
  }

  function onListTouchCancel(): void {
    endListGesture()
  }

  function onListPointerDown(event: PointerEvent): void {
    const el = viewport.value
    if (!el || el.scrollHeight <= el.clientHeight) return
    const rect = el.getBoundingClientRect()
    const scrollbarHitWidth = Math.max(el.offsetWidth - el.clientWidth, 12)
    if (event.clientX < rect.right - scrollbarHitWidth) return
    beginListGesture('pointer', event.clientY)
  }

  function onListPointerMove(event: PointerEvent): void {
    if (isListGestureActive && event.buttons !== 0) {
      if (lastGestureClientY !== null) {
        updateUpwardPaginationIntent(event.clientY < lastGestureClientY)
      }
      lastGestureClientY = event.clientY
      markListScrolling()
    }
  }

  function onListPointerEnd(): void {
    endListGesture()
  }

  function onListScrollEnd(): void {
    if (!isListGestureActive) {
      finishListScrollingAfterIdle(0)
    }
  }

  function markKeyboardScrollIntent(isUpward: boolean): void {
    if (!isListScrolling.value) {
      options.onGestureStart('keyboard')
    }
    updateUpwardPaginationIntent(isUpward)
    markListScrolling()
  }

  function markWheelScrollIntent(isUpward: boolean): void {
    options.onGestureStart('wheel')
    updateUpwardPaginationIntent(isUpward)
    markListScrolling()
  }

  function isGestureActive(): boolean {
    return isListGestureActive
  }

  function consumeUpwardPaginationIntent(): boolean {
    const armed = hasUpwardPaginationIntent
    hasUpwardPaginationIntent = false
    return armed
  }

  function armPendingHistoryLoadAtIdle(): void {
    pendingHistoryLoadAtIdle = true
  }

  function reset(): void {
    if (scrollIdleTimer !== null) {
      window.clearTimeout(scrollIdleTimer)
      scrollIdleTimer = null
    }
    isListScrolling.value = false
    isListGestureActive = false
    pendingHistoryLoadAtIdle = false
    hasUpwardPaginationIntent = false
    lastGestureClientY = null
  }

  function resetIntentForSessionChange(): void {
    pendingHistoryLoadAtIdle = false
    hasUpwardPaginationIntent = false
    lastGestureClientY = null
  }

  return {
    isListScrolling,
    onListTouchStart,
    onListTouchMove,
    onListTouchEnd,
    onListTouchCancel,
    onListPointerDown,
    onListPointerMove,
    onListPointerEnd,
    onListScrollEnd,
    markListScrolling,
    markWheelScrollIntent,
    markKeyboardScrollIntent,
    updateUpwardPaginationIntent,
    consumeUpwardPaginationIntent,
    armPendingHistoryLoadAtIdle,
    isGestureActive,
    reset,
    resetIntentForSessionChange
  }
}
