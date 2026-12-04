import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { shallowRef } from 'vue'
import { useChatScrollController } from '@/composables/chat/useChatScrollController'

describe('useChatScrollController', () => {
  let callbacks: Map<number, FrameRequestCallback>
  let nextFrameId: number

  const flushFrame = () => {
    const pending = Array.from(callbacks.values())
    callbacks.clear()
    pending.forEach((callback) => callback(0))
  }

  beforeEach(() => {
    callbacks = new Map()
    nextFrameId = 1
    vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => {
      const id = nextFrameId
      nextFrameId += 1
      callbacks.set(id, callback)
      return id
    })
    vi.spyOn(window, 'cancelAnimationFrame').mockImplementation((id) => {
      callbacks.delete(id)
    })
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  function setup() {
    let scrollTop = 0
    let autoFollowEnabled = true
    const writes: number[] = []
    const viewport = document.createElement('div')
    Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => 500 })
    Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => 1500 })
    Object.defineProperty(viewport, 'scrollTop', {
      configurable: true,
      get: () => scrollTop,
      set: (value: number) => {
        scrollTop = value
        writes.push(value)
      }
    })
    const controller = useChatScrollController({
      viewport: shallowRef(viewport),
      canAutoFollow: () => autoFollowEnabled,
      resolveMessageTop: (messageId) => (messageId === 'm1' ? 360 : null)
    })
    const epoch = controller.beginSession('s1')
    return {
      controller,
      epoch,
      writes,
      getScrollTop: () => scrollTop,
      setScrollTop: (value: number) => {
        scrollTop = value
      },
      setAutoFollowEnabled: (enabled: boolean) => {
        autoFollowEnabled = enabled
      }
    }
  }

  it('restores user ownership when an indicator navigation completes', () => {
    const { controller, epoch } = setup()

    // The user owns the viewport after scrolling away from the bottom.
    controller.notifyUserGestureStart('wheel')
    controller.notifyUserGestureEnd()
    expect(controller.state.value.userOwned).toBe(true)

    const requestId = controller.request({
      sessionEpoch: epoch,
      reason: 'indicator-navigation',
      target: { kind: 'message', messageId: 'm1', align: 'one-third' }
    })
    expect(requestId).not.toBeNull()
    expect(controller.state.value.mode).toBe('navigating')

    flushFrame()
    controller.notifyViewportScroll()

    // Without a completion transition the state would stay 'navigating' with userOwned false,
    // silently blocking measurement anchoring, history prepend and auto-follow.
    expect(controller.state.value.mode).toBe('reading')
    expect(controller.state.value.userOwned).toBe(true)
  })

  it('keeps explicit earlier-history navigation above automatic bottom following', () => {
    const { controller, epoch, getScrollTop } = setup()
    controller.requestImmediate({
      sessionEpoch: epoch,
      reason: 'session-restore',
      target: { kind: 'bottom' }
    })
    controller.notifyViewportScroll()
    flushFrame()

    controller.requestImmediate({
      sessionEpoch: epoch,
      reason: 'history-navigation',
      target: { kind: 'absolute', top: 0 }
    })
    flushFrame()
    controller.notifyViewportScroll()
    expect(getScrollTop()).toBe(0)
    expect(controller.notifyViewportResize()).toBeNull()
    flushFrame()
    expect(getScrollTop()).toBe(0)
    controller.dispose()
  })
})
