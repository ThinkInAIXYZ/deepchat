import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import DcButton from '@dc-ui/components/button/DcButton.vue'

describe('DcButton accessibility', () => {
  it.each([undefined, 'Record'])(
    'preserves live caller busy state with tooltip %s',
    async (tooltip) => {
      const wrapper = mount(DcButton, { props: { tooltip, loading: true } })
      const button = wrapper.get('button')
      expect(button.attributes('aria-busy')).toBe('true')
      await wrapper.setProps({ loading: false, 'aria-busy': true })
      expect(button.attributes('aria-busy')).toBe('true')
      await wrapper.setProps({ 'aria-busy': false })
      expect(button.attributes('aria-busy')).toBe('false')
      wrapper.unmount()
    }
  )

  it('preserves an explicit accessible name and updates it with its caller', async () => {
    const wrapper = mount(DcButton, {
      props: { size: 'icon', label: 'Fallback' },
      attrs: { 'aria-label': 'Open workspace' }
    })

    expect(wrapper.get('button').attributes('aria-label')).toBe('Open workspace')
    await wrapper.setProps({ 'aria-label': 'Close workspace' })
    expect(wrapper.get('button').attributes('aria-label')).toBe('Close workspace')
    wrapper.unmount()
  })

  it('keeps the button element and focus stable when tooltip toggles', async () => {
    const wrapper = mount(DcButton, {
      attachTo: document.body,
      props: { label: 'Collapse sidebar', tooltip: undefined }
    })

    const initialButton = wrapper.get('button').element as HTMLButtonElement
    initialButton.focus()
    expect(document.activeElement).toBe(initialButton)

    await wrapper.setProps({ tooltip: 'Expand sidebar' })
    expect(wrapper.get('button').element).toBe(initialButton)
    expect(document.activeElement).toBe(initialButton)

    await wrapper.setProps({ tooltip: undefined })
    expect(wrapper.get('button').element).toBe(initialButton)
    expect(document.activeElement).toBe(initialButton)

    wrapper.unmount()
  })
})
