import { mount } from '@vue/test-utils'
import { nextTick } from 'vue'
import { describe, expect, it, vi } from 'vitest'
import ChatMinimap from '@/components/chat/ChatMinimap.vue'
import type { MinimapTick } from '@/features/chat-page/model/minimapTicks'

vi.mock('vue-i18n', () => ({
  useI18n: () => ({
    t: (key: string) => key
  })
}))

const ticks: MinimapTick[] = [
  { id: 'm1', top: 0, height: 0.2 },
  { id: 'm2', top: 0.2, height: 0.2 },
  { id: 'm3', top: 0.4, height: 0.6 }
]

const railHeight = 200

async function mountRail(props: Partial<InstanceType<typeof ChatMinimap>['$props']> = {}) {
  const wrapper = mount(ChatMinimap, {
    props: {
      visible: true,
      ticks,
      viewport: { top: 0.2, height: 0.2 },
      previewText: 'the hovered message',
      ...props
    }
  })
  const rail = wrapper.get('[data-testid="chat-minimap-rail"]').element as HTMLElement
  // jsdom reports a zero-sized rect, which would make every position collapse onto the top.
  rail.getBoundingClientRect = () =>
    ({ top: 0, left: 0, bottom: railHeight, right: 40, width: 40, height: railHeight }) as DOMRect
  return { wrapper, rail }
}

// jsdom has no PointerEvent, and the rail only reads clientY, so a MouseEvent carries the position.
function pointerAtPx(rail: HTMLElement, offsetY: number, type = 'pointermove') {
  rail.dispatchEvent(new MouseEvent(type, { bubbles: true, clientY: offsetY }))
}

describe('ChatMinimap', () => {
  it('keeps the preview open when crossing between the rail and the panel', async () => {
    vi.useFakeTimers()
    const { wrapper, rail } = await mountRail()

    try {
      pointerAtPx(rail, 5)
      await nextTick()
      const panel = document.querySelector('[data-testid="chat-minimap-preview-panel"]')!

      pointerAtPx(rail, 5, 'pointerleave')
      panel.dispatchEvent(new MouseEvent('pointerenter'))
      await vi.advanceTimersByTimeAsync(300)
      expect(wrapper.emitted('hover')).toEqual([['m1']])
      expect(panel.isConnected).toBe(true)

      panel.dispatchEvent(new MouseEvent('pointerleave'))
      pointerAtPx(rail, 5)
      await vi.advanceTimersByTimeAsync(300)
      expect(wrapper.emitted('hover')).toEqual([['m1']])

      pointerAtPx(rail, 5, 'pointerleave')
      await vi.advanceTimersByTimeAsync(300)
      expect(wrapper.emitted('hover')?.at(-1)).toEqual([null])
      expect(panel.isConnected).toBe(false)
    } finally {
      wrapper.unmount()
      vi.useRealTimers()
    }
  })

  it('walks the marks with the arrow keys and jumps to either end with Home/End', async () => {
    const { wrapper } = await mountRail()
    const rail = wrapper.get('[data-testid="chat-minimap-rail"]')

    // The window sits on m2, so stepping down reaches m3 and stepping up reaches m1.
    await rail.trigger('keydown', { key: 'ArrowDown' })
    await rail.trigger('keydown', { key: 'ArrowUp' })
    await rail.trigger('keydown', { key: 'Home' })
    await rail.trigger('keydown', { key: 'End' })

    expect(wrapper.emitted('jump')).toEqual([['m3'], ['m1'], ['m1'], ['m3']])
  })
})
