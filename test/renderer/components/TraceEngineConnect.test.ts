import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import TraceEngineConnect from '../../../src/renderer/settings/components/TraceEngineConnect.vue'
import type { LLM_PROVIDER } from '@shared/types/provider'

const client = vi.hoisted(() => ({
  beginTraceEngineConnect: vi.fn(),
  finishTraceEngineConnect: vi.fn(),
  cancelTraceEngineConnect: vi.fn()
}))

vi.mock('@api/OAuthClient', () => ({ createOAuthClient: () => client }))
vi.mock('vue-i18n', () => ({ useI18n: () => ({ t: (key: string) => key }) }))
vi.mock('@dc-ui/components/button', () => ({
  DcButton: { template: '<button type="button"><slot /></button>' }
}))
vi.mock('@dc-ui/components/inline-error', () => ({
  DcInlineError: { props: ['error'], template: '<p>{{ error }}</p>' }
}))
vi.mock('@iconify/vue', () => ({ Icon: { template: '<i />' } }))

const provider: LLM_PROVIDER = {
  id: 'trace-engine',
  name: 'Trace Engine',
  apiType: 'openai-completions',
  apiKey: '',
  baseUrl: 'http://127.0.0.1:47631/v1',
  enable: true
}

describe('TraceEngineConnect', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    client.beginTraceEngineConnect.mockResolvedValue('TULIP-42')
  })

  const setup = async () => {
    const wrapper = mount(TraceEngineConnect, { props: { provider } })
    await wrapper.get('[data-testid="trace-engine-connect-button"]').trigger('click')
    await flushPromises()
    return wrapper
  }

  it('shows the code while waiting, then reports success', async () => {
    let approve = (_approved: boolean) => {}
    client.finishTraceEngineConnect.mockReturnValue(
      new Promise<boolean>((resolve) => (approve = resolve))
    )
    const wrapper = await setup()
    expect(wrapper.get('[data-testid="trace-engine-code"]').text()).toBe('TULIP-42')

    approve(true)
    await flushPromises()
    expect(client.finishTraceEngineConnect).toHaveBeenCalledWith('trace-engine')
    expect(wrapper.emitted('auth-success')).toHaveLength(1)
    expect(wrapper.find('[data-testid="trace-engine-code"]').exists()).toBe(false)
  })

  it.each([false, true])('cancels quietly when approval ends with %s', async (approved) => {
    let finish = (_approved: boolean) => {}
    client.finishTraceEngineConnect.mockReturnValue(
      new Promise<boolean>((resolve) => (finish = resolve))
    )
    const wrapper = await setup()
    await wrapper.get('[data-testid="trace-engine-cancel-button"]').trigger('click')
    expect(client.cancelTraceEngineConnect).toHaveBeenCalledOnce()

    finish(approved)
    await flushPromises()
    expect(wrapper.emitted('auth-success')).toBeUndefined()
    expect(wrapper.emitted('auth-error')).toBeUndefined()
  })

  it('does not wait for approval after the page closes', async () => {
    let start = (_code: string) => {}
    client.beginTraceEngineConnect.mockReturnValue(
      new Promise<string>((resolve) => (start = resolve))
    )
    const wrapper = await setup()
    wrapper.unmount()
    expect(client.cancelTraceEngineConnect).toHaveBeenCalledOnce()

    start('TULIP-42')
    await flushPromises()
    expect(client.finishTraceEngineConnect).not.toHaveBeenCalled()
  })

  it('shows why connecting failed', async () => {
    client.finishTraceEngineConnect.mockRejectedValue(new Error('Denied'))
    const wrapper = await setup()
    expect(wrapper.get('[data-testid="trace-engine-error"]').text()).toBe('Denied')
    expect(wrapper.emitted('auth-error')).toEqual([['Denied']])
  })
})
