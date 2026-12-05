import { mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import ScrollToLatestPill from '@/components/chat/ScrollToLatestPill.vue'

vi.mock('vue-i18n', () => ({
  useI18n: () => ({
    t: (key: string) => key
  })
}))

describe('ScrollToLatestPill', () => {
  it('carries an accessible name for the icon-only control', () => {
    const wrapper = mount(ScrollToLatestPill, { props: { visible: true } })

    expect(wrapper.get('[data-testid="scroll-to-latest-return"]').attributes('aria-label')).toBe(
      'chat.messages.scrollToLatest'
    )
  })
})
