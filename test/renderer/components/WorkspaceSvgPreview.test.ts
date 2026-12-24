import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import WorkspaceSvgPreview from '@/components/sidepanel/viewer/WorkspaceSvgPreview.vue'

vi.mock('vue-i18n', () => ({
  useI18n: () => ({
    t: (key: string) => key
  })
}))

vi.mock('@api/DeviceClient', () => ({
  createDeviceClient: vi.fn(() => ({
    sanitizeSvgContent: vi.fn(async (content: string) => content)
  }))
}))

describe('WorkspaceSvgPreview', () => {
  it.each([
    '',
    'xmlns:xlink="http://www.w3.org/1999/xlink"',
    'aria-label="a > b" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"',
    "aria-label='a > b xmlns= xmlns:xlink='"
  ])('loads local references as well-formed SVG with root attributes %j', async (namespace) => {
    const wrapper = mount(WorkspaceSvgPreview, {
      props: {
        block: {
          content: `<svg ${namespace}><path id="p" d="M1 1"/><use xlink:href="#p"/></svg>`,
          artifact: { type: 'image/svg+xml', title: 'Diagram' }
        }
      }
    })
    await flushPromises()
    const url = wrapper.get('img').attributes('src')
    const xml = decodeURIComponent(url.slice(url.indexOf(',') + 1))
    const doc = new DOMParser().parseFromString(xml, 'image/svg+xml')
    expect(doc.documentElement.namespaceURI).toBe('http://www.w3.org/2000/svg')
    expect(doc.querySelector('use')?.getAttributeNS('http://www.w3.org/1999/xlink', 'href')).toBe(
      '#p'
    )
  })

  it('uses full-height flex classes for sanitized previews', async () => {
    const wrapper = mount(WorkspaceSvgPreview, {
      props: {
        block: {
          content: '<svg viewBox="0 0 10 10"><rect width="10" height="10" /></svg>',
          artifact: { type: 'image/svg+xml', title: 'Diagram' }
        }
      }
    })

    await flushPromises()
    expect(wrapper.find('svg').exists()).toBe(false)
    expect(wrapper.get('img').attributes('src')).toMatch(/^data:image\/svg\+xml/)

    expect(wrapper.get('[data-testid="svg-artifact-root"]').classes()).toEqual(
      expect.arrayContaining([
        'artifact-dialog-content',
        'flex',
        'h-full',
        'min-h-0',
        'w-full',
        'overflow-auto'
      ])
    )
    expect(wrapper.get('[data-testid="svg-artifact-content"]').classes()).toEqual(
      expect.arrayContaining([
        'flex',
        'min-h-full',
        'w-full',
        'flex-1',
        'items-center',
        'justify-center'
      ])
    )
  })
})
