import { beforeEach, describe, expect, it, vi } from 'vitest'
import { mount, flushPromises } from '@vue/test-utils'

const getAcpRegistryIconMarkup = vi.fn()
const retryRegistryIconUrl = 'https://cdn.agentclientprotocol.com/registry/v1/latest/dimcode.svg'

vi.mock('@api/ConfigClient', () => ({
  createConfigClient: vi.fn(() => ({
    getAcpRegistryIconMarkup
  }))
}))

describe('AcpAgentIcon', () => {
  beforeEach(() => {
    getAcpRegistryIconMarkup.mockReset()
  })

  it('does not memoize empty markup results', async () => {
    getAcpRegistryIconMarkup
      .mockResolvedValueOnce(null)
      .mockResolvedValueOnce(
        '<svg viewBox="0 0 16 16"><path fill="currentColor" d="M0 0h16v16H0z" /></svg>'
      )

    const AcpAgentIcon = (await import('@/components/icons/AcpAgentIcon.vue')).default
    const firstWrapper = mount(AcpAgentIcon, {
      props: {
        agentId: 'dimcode',
        icon: retryRegistryIconUrl,
        alt: 'DimCode',
        fallbackText: 'DimCode'
      }
    })

    await flushPromises()
    expect(firstWrapper.find('.acp-registry-icon').exists()).toBe(false)
    expect(getAcpRegistryIconMarkup).toHaveBeenCalledTimes(1)

    const secondWrapper = mount(AcpAgentIcon, {
      props: {
        agentId: 'dimcode',
        icon: retryRegistryIconUrl,
        alt: 'DimCode',
        fallbackText: 'DimCode'
      }
    })

    await flushPromises()
    expect(getAcpRegistryIconMarkup).toHaveBeenCalledTimes(2)
    expect(secondWrapper.find('svg').exists()).toBe(false)
    expect(secondWrapper.get('.acp-registry-icon').attributes('style')).toContain(
      'data:image/svg+xml'
    )
  })
})
