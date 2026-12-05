import { nextTick, watch, type MaybeRefOrGetter, type Ref, toValue } from 'vue'
import { tryOnMounted, tryOnScopeDispose, useResizeObserver } from '@vueuse/core'
import type { useSessionStore } from '@/stores/ui/session'

export const restoreSessionListScrollTop = (
  listElement: HTMLElement | null,
  scrollTop: number | null
) => {
  if (scrollTop === null || !listElement) {
    return
  }

  listElement.scrollTop = scrollTop
}

interface UseSessionListAutoFillOptions {
  sessionStore: ReturnType<typeof useSessionStore>
  sessionListRef: Ref<HTMLElement | null>
  collapsed: MaybeRefOrGetter<boolean>
  canAutoFill: MaybeRefOrGetter<boolean>
  suspended: MaybeRefOrGetter<boolean>
  fillCheckSources: MaybeRefOrGetter<unknown>[]
}

export function useSessionListAutoFill(options: UseSessionListAutoFillOptions) {
  const { sessionStore, sessionListRef } = options

  let scrollFrame: number | null = null
  let fillFrame: number | null = null
  let isFillingSessionList = false

  const performSessionListScrollCheck = () => {
    const listElement = sessionListRef.value
    if (
      !listElement ||
      toValue(options.suspended) ||
      sessionStore.loadingMore ||
      !sessionStore.hasMore
    ) {
      return
    }

    const distanceToBottom =
      listElement.scrollHeight - listElement.scrollTop - listElement.clientHeight

    if (distanceToBottom <= 96) {
      void sessionStore.loadNextPage()
    }
  }

  const handleSessionListScroll = () => {
    if (scrollFrame !== null) {
      return
    }

    scrollFrame = window.requestAnimationFrame(() => {
      scrollFrame = null
      performSessionListScrollCheck()
    })
  }

  const ensureSessionListFilled = async () => {
    if (
      isFillingSessionList ||
      toValue(options.suspended) ||
      toValue(options.collapsed) ||
      !toValue(options.canAutoFill)
    ) {
      return
    }
    isFillingSessionList = true
    try {
      const MAX_FILL_ROUNDS = 50
      for (let round = 0; round < MAX_FILL_ROUNDS; round += 1) {
        await nextTick()
        const listElement = sessionListRef.value
        if (
          !listElement ||
          toValue(options.suspended) ||
          toValue(options.collapsed) ||
          !toValue(options.canAutoFill) ||
          !sessionStore.hasMore ||
          sessionStore.loadingMore ||
          sessionStore.loading
        ) {
          return
        }
        if (listElement.scrollHeight > listElement.clientHeight + 1) {
          return
        }
        const beforeCount = sessionStore.sessions.length
        const beforeHasMore = sessionStore.hasMore
        await sessionStore.loadNextPage()
        if (
          beforeHasMore === sessionStore.hasMore &&
          sessionStore.hasMore &&
          sessionStore.sessions.length <= beforeCount
        ) {
          return
        }
      }
    } finally {
      isFillingSessionList = false
    }
  }

  const scheduleSessionListFillCheck = () => {
    if (fillFrame !== null) {
      return
    }

    fillFrame = window.requestAnimationFrame(() => {
      fillFrame = null
      void ensureSessionListFilled()
    })
  }

  watch(
    [
      () => sessionStore.sessions.length,
      () => sessionStore.hasMore,
      () => sessionStore.loading,
      () => sessionStore.groupMode,
      () => toValue(options.collapsed),
      ...options.fillCheckSources.map((source) => () => toValue(source))
    ],
    () => {
      scheduleSessionListFillCheck()
    },
    { immediate: true }
  )

  useResizeObserver(sessionListRef, () => {
    scheduleSessionListFillCheck()
  })

  tryOnMounted(() => {
    scheduleSessionListFillCheck()
  })

  tryOnScopeDispose(() => {
    if (scrollFrame !== null) {
      window.cancelAnimationFrame(scrollFrame)
      scrollFrame = null
    }

    if (fillFrame !== null) {
      window.cancelAnimationFrame(fillFrame)
      fillFrame = null
    }
  })

  return {
    handleSessionListScroll,
    ensureSessionListFilled
  }
}
