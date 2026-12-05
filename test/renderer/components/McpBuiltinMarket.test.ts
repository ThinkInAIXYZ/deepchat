import { describe, expect, it, vi } from 'vitest'
import { defineComponent } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'

const buttonStub = defineComponent({
  name: 'Button',
  inheritAttrs: false,
  props: {
    disabled: {
      type: Boolean,
      default: false
    }
  },
  emits: ['click'],
  template:
    '<button v-bind="$attrs" :disabled="disabled" @click="$emit(\'click\')"><slot /></button>'
})

const inputStub = defineComponent({
  name: 'Input',
  inheritAttrs: false,
  props: {
    modelValue: {
      type: [String, Number],
      default: ''
    }
  },
  emits: ['update:modelValue', 'update:model-value'],
  setup(_, { emit }) {
    const handleInput = (event: Event) => {
      const value = (event.target as HTMLInputElement).value
      emit('update:modelValue', value)
      emit('update:model-value', value)
    }

    return { handleInput }
  },
  template: '<input v-bind="$attrs" :value="modelValue" @input="handleInput" />'
})

const separatorStub = defineComponent({
  name: 'Separator',
  template: '<hr />'
})

const iconStub = defineComponent({
  name: 'Icon',
  template: '<i />'
})

const findButtonByText = (wrapper: ReturnType<typeof mount>, text: string) => {
  const button = wrapper.findAll('button').find((item) => item.text().includes(text))
  if (!button) {
    throw new Error(`Button not found: ${text}`)
  }
  return button
}

describe('McpBuiltinMarket', () => {
  async function setup(options?: {
    getMcpRouterApiKey?: ReturnType<typeof vi.fn>
    listMcpRouterServers?: ReturnType<typeof vi.fn>
    listInstalledServerIds?: ReturnType<typeof vi.fn>
    installMcpRouterServer?: ReturnType<typeof vi.fn>
    waitForLoad?: boolean
  }) {
    vi.resetModules()

    const mcpClient = {
      getMcpRouterApiKey: options?.getMcpRouterApiKey ?? vi.fn().mockResolvedValue('router-key'),
      setMcpRouterApiKey: vi.fn().mockResolvedValue(undefined),
      isServerInstalled: vi.fn().mockResolvedValue(false),
      listInstalledServerIds: options?.listInstalledServerIds ?? vi.fn().mockResolvedValue([]),
      listMcpRouterServers:
        options?.listMcpRouterServers ??
        vi.fn().mockResolvedValue({
          servers: [
            {
              uuid: 'router-item-1',
              created_at: '2026-06-11T00:00:00.000Z',
              updated_at: '2026-06-11T00:00:00.000Z',
              name: 'context7',
              author_name: 'upstash',
              title: 'Context7',
              description: 'Fetch current docs',
              content: 'Documentation helper',
              server_key: 'context7',
              config_name: 'Context7',
              server_url: 'https://mcp.context7.com/mcp'
            }
          ]
        }),
      installMcpRouterServer: options?.installMcpRouterServer ?? vi.fn().mockResolvedValue(true)
    }
    const notifyRenderer = vi.fn(() => true)

    vi.doMock('@api/McpClient', () => ({
      createMcpClient: () => mcpClient
    }))
    vi.doMock('@renderer-notifications/rendererNotificationPort', () => ({
      notifyRenderer
    }))
    vi.doMock('vue-i18n', () => ({
      useI18n: () => ({
        t: (key: string) => key
      })
    }))
    vi.doMock('@dc-ui/components/button', () => ({
      DcButton: buttonStub
    }))
    vi.doMock('@shadcn/components/ui/input', () => ({
      Input: inputStub
    }))
    vi.doMock('@shadcn/components/ui/separator', () => ({
      Separator: separatorStub
    }))
    vi.doMock('@iconify/vue', () => ({
      Icon: iconStub
    }))

    const McpBuiltinMarket = (
      await import('../../../src/renderer/src/features/mcp/McpBuiltinMarket.vue')
    ).default
    const wrapper = mount(McpBuiltinMarket)
    if (options?.waitForLoad !== false) {
      await flushPromises()
    }

    return {
      wrapper,
      mcpClient,
      notifyRenderer
    }
  }

  it('synchronizes installed router authorization when the API key is cleared', async () => {
    const { wrapper, mcpClient, notifyRenderer } = await setup()

    await wrapper.get('input').setValue('   ')
    await findButtonByText(wrapper, 'common.save').trigger('click')
    await flushPromises()

    expect(mcpClient.setMcpRouterApiKey).toHaveBeenCalledWith('')
    // 成功反馈走按钮 ✅ 态，不再弹 toast
    expect(notifyRenderer).not.toHaveBeenCalled()
  })

  it('prevents duplicate installs while an item is pending', async () => {
    let resolveInstall: ((value: boolean) => void) | undefined
    const installMcpRouterServer = vi.fn(
      () => new Promise<boolean>((resolve) => (resolveInstall = resolve))
    )
    const { wrapper } = await setup({ installMcpRouterServer })
    const installButton = findButtonByText(wrapper, 'mcp.market.install')

    await installButton.trigger('click')
    await installButton.trigger('click')

    expect(installMcpRouterServer).toHaveBeenCalledTimes(1)
    expect(installButton.attributes('disabled')).toBeDefined()
    expect(wrapper.get('input').attributes('disabled')).toBeDefined()
    expect(findButtonByText(wrapper, 'common.save').attributes('disabled')).toBeDefined()

    resolveInstall?.(true)
    await flushPromises()
    expect(wrapper.text()).toContain('mcp.market.installed')
  })

  it('shows an explicit retry action after a page load failure', async () => {
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    const listMcpRouterServers = vi
      .fn()
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce({ servers: [] })
    const { wrapper } = await setup({ listMcpRouterServers })

    expect(wrapper.text()).toContain('common.error.operationFailed')
    await findButtonByText(wrapper, 'common.retry').trigger('click')
    await flushPromises()

    expect(listMcpRouterServers).toHaveBeenCalledTimes(2)
    expect(wrapper.text()).toContain('mcp.market.empty')
    consoleError.mockRestore()
  })

  it('does not expose an empty writable API key after loading fails', async () => {
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    const getMcpRouterApiKey = vi
      .fn()
      .mockRejectedValueOnce(new Error('keychain unavailable'))
      .mockResolvedValueOnce('router-key')
    const { wrapper } = await setup({ getMcpRouterApiKey })

    expect(wrapper.text()).toContain('common.error.requestFailed')
    expect(wrapper.get('input').attributes('disabled')).toBeDefined()
    await findButtonByText(wrapper, 'common.retry').trigger('click')
    await flushPromises()

    expect(getMcpRouterApiKey).toHaveBeenCalledTimes(2)
    expect(wrapper.text()).not.toContain('common.error.requestFailed')
    expect(wrapper.get('input').element).toMatchObject({ value: 'router-key' })
    consoleError.mockRestore()
  })
})
