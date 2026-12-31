import { beforeEach, describe, expect, it, vi } from 'vitest'
import { computed, defineComponent, inject, provide } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import type { LLM_PROVIDER } from '@shared/types/provider'

const dialogKey = Symbol('dialog')

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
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
  emits: ['update:modelValue'],
  template:
    '<input v-bind="$attrs" :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />'
})

const buttonStub = defineComponent({
  name: 'Button',
  inheritAttrs: false,
  emits: ['click'],
  template: '<button v-bind="$attrs" @click="$emit(\'click\', $event)"><slot /></button>'
})

const copyButtonStub = defineComponent({
  name: 'CopyButton',
  inheritAttrs: false,
  props: {
    copyText: {
      type: String,
      default: ''
    }
  },
  template: '<button v-bind="$attrs" type="button"><slot /></button>'
})

const dialogStub = defineComponent({
  name: 'Dialog',
  props: {
    open: Boolean
  },
  emits: ['update:open'],
  setup(props, { emit }) {
    provide(dialogKey, {
      open: computed(() => props.open),
      setOpen: (open: boolean) => emit('update:open', open)
    })
  },
  template: '<div><slot /></div>'
})

const dialogTriggerStub = defineComponent({
  name: 'DialogTrigger',
  setup() {
    return { dialog: inject(dialogKey) }
  },
  template: '<div @click="dialog.setOpen(true)"><slot /></div>'
})

const dialogContentStub = defineComponent({
  name: 'DialogContent',
  inheritAttrs: false,
  setup() {
    return { dialog: inject(dialogKey) }
  },
  template:
    '<div v-if="dialog.open.value" v-bind="$attrs"><button data-testid="dialog-dismiss" type="button" @click="dialog.setOpen(false)">dismiss</button><slot /></div>'
})

const createProvider = (overrides?: Partial<LLM_PROVIDER>): LLM_PROVIDER => ({
  id: 'deepseek',
  name: 'DeepSeek',
  apiType: 'openai-compatible',
  apiKey: 'stored-fake-key',
  baseUrl: 'https://api.deepseek.com/v1',
  enable: true,
  custom: false,
  ...overrides
})

async function setup(provider = createProvider()) {
  vi.resetModules()

  const oauthClient = {
    connectTokenDance: vi.fn().mockResolvedValue(true),
    cancelTokenDanceConnect: vi.fn().mockResolvedValue(undefined)
  }
  vi.doMock('@api/OAuthClient', () => ({ createOAuthClient: () => oauthClient }))
  const providerClient = {
    getKeyStatus: vi.fn().mockResolvedValue(null)
  }
  const modelCheckStore = {
    openDialog: vi.fn()
  }
  let wrapper: ReturnType<typeof mount>
  const save = vi.fn(async (_id: string, updates: { apiKey: string; baseUrl: string }) => {
    await wrapper.setProps({ provider: { ...wrapper.props('provider'), ...updates } })
  })

  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string, params?: Record<string, unknown>) =>
        key === 'settings.provider.urlFormat' ? `Default: ${params?.defaultUrl ?? ''}` : key
    })
  }))
  vi.doMock('@api/ProviderClient', () => ({
    createProviderClient: () => providerClient
  }))
  vi.doMock('@/stores/modelCheck', () => ({
    useModelCheckStore: () => modelCheckStore
  }))
  vi.doMock('@shadcn/components/ui/input', () => ({ Input: inputStub }))
  vi.doMock('@dc-ui/components/button', () => ({
    DcButton: buttonStub,
    DcCopyButton: copyButtonStub
  }))
  vi.doMock('@dc-ui/components/inline-error', () => ({
    DcInlineError: defineComponent({
      name: 'DcInlineError',
      inheritAttrs: false,
      props: { error: String },
      template: '<p v-bind="$attrs" role="alert">{{ error }}</p>'
    })
  }))
  vi.doMock('@dc-ui/components/confirm-dialog', () => ({
    DcConfirmDialog: defineComponent({
      name: 'DcConfirmDialog',
      inheritAttrs: false,
      props: { open: Boolean, busy: Boolean, confirmAttrs: Object },
      emits: ['confirm', 'update:open'],
      template:
        '<div v-if="open"><slot /><button v-bind="confirmAttrs" :disabled="busy" @click="$emit(\'confirm\')">confirm</button></div>'
    })
  }))
  vi.doMock('@shadcn/components/ui/label', () => ({
    Label: defineComponent({
      name: 'Label',
      inheritAttrs: false,
      template: '<label v-bind="$attrs"><slot /></label>'
    })
  }))
  vi.doMock('@shadcn/components/ui/dialog', () => ({
    Dialog: dialogStub,
    DialogContent: dialogContentStub,
    DialogDescription: passthrough('DialogDescription'),
    DialogFooter: passthrough('DialogFooter'),
    DialogHeader: passthrough('DialogHeader'),
    DialogTitle: passthrough('DialogTitle'),
    DialogTrigger: dialogTriggerStub
  }))
  vi.doMock('@shadcn/components/ui/spinner', () => ({ Spinner: passthrough('Spinner') }))
  vi.doMock('@iconify/vue', () => ({ Icon: passthrough('Icon') }))

  const ProviderApiConfig = (
    await import('../../../src/renderer/settings/components/ProviderApiConfig.vue')
  ).default

  wrapper = mount(ProviderApiConfig, {
    props: {
      provider,
      save,
      providerWebsites: {
        official: 'https://example.com',
        apiKey: 'https://example.com/key',
        docs: 'https://example.com/docs',
        models: 'https://example.com/models',
        defaultBaseUrl: 'https://api.deepseek.com/v1'
      }
    },
    global: {
      stubs: {
        GitHubCopilotOAuth: true,
        ChatGPTAuth: true,
        GrokOAuth: true
      }
    }
  })
  await flushPromises()

  return { wrapper, providerClient, modelCheckStore, oauthClient, save }
}

async function openEditor(wrapper: ReturnType<typeof mount>) {
  await wrapper.get('[data-testid="provider-connection-edit"]').trigger('click')
  await flushPromises()
}

describe('ProviderApiConfig', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('removes a stored key only after confirmation and reports write failures safely', async () => {
    const { wrapper, save } = await setup()
    await wrapper.get('[data-testid="provider-remove-key"]').trigger('click')
    expect(save).not.toHaveBeenCalled()
    save.mockRejectedValueOnce(new Error('write failed: stored-fake-key'))
    await wrapper.get('[data-testid="provider-remove-key-confirm"]').trigger('click')
    await flushPromises()

    expect(save).toHaveBeenCalledWith('deepseek', {
      apiKey: '',
      baseUrl: 'https://api.deepseek.com/v1'
    })
    expect(wrapper.get('[data-testid="provider-connection-error"]').text()).toBe(
      'settings.deepchatAgents.saveFeedback.saveFailed'
    )
    expect(wrapper.text()).not.toContain('write failed')

    wrapper.findComponent({ name: 'DcConfirmDialog' }).vm.$emit('update:open', false)
    await flushPromises()
    expect(wrapper.find('[data-testid="provider-connection-error"]').exists()).toBe(false)
    await wrapper.get('[data-testid="provider-remove-key"]').trigger('click')
    expect(wrapper.find('[data-testid="provider-connection-error"]').exists()).toBe(false)
  })

  it('retains a failed draft and shows only a generic redacted error', async () => {
    const { wrapper, save } = await setup()
    save.mockRejectedValueOnce(new Error('write failed: replacement-fake-key'))
    await openEditor(wrapper)
    await wrapper.get('[data-testid="provider-api-key-input"]').setValue('replacement-fake-key')
    await wrapper.get('form').trigger('submit')
    await flushPromises()

    expect(wrapper.get('[data-testid="provider-connection-error"]').text()).toBe(
      'settings.deepchatAgents.saveFeedback.saveFailed'
    )
    expect(wrapper.text()).not.toContain('write failed')
    expect(
      (wrapper.get('[data-testid="provider-api-key-input"]').element as HTMLInputElement).value
    ).toBe('replacement-fake-key')
  })

  it('discards drafts on cancel and controlled dismissal before reopening', async () => {
    const { wrapper, save } = await setup()
    await openEditor(wrapper)
    await wrapper.get('[data-testid="provider-api-url-input"]').setValue('https://draft.example/v1')
    await wrapper.get('[data-testid="provider-connection-cancel"]').trigger('click')
    await openEditor(wrapper)
    expect(
      (wrapper.get('[data-testid="provider-api-url-input"]').element as HTMLInputElement).value
    ).toBe('https://api.deepseek.com/v1')

    await wrapper.get('[data-testid="provider-api-key-input"]').setValue('discard-fake-key')
    await wrapper.get('[data-testid="dialog-dismiss"]').trigger('click')
    await openEditor(wrapper)
    expect(
      (wrapper.get('[data-testid="provider-api-key-input"]').element as HTMLInputElement).value
    ).toBe('')
    expect(save).not.toHaveBeenCalled()
  })

  it('uses OAuth without generic key controls for ChatGPT and Copilot', async () => {
    const chatgpt = await setup(createProvider({ id: 'chatgpt', apiType: 'chatgpt', apiKey: '' }))
    expect(chatgpt.wrapper.find('[data-testid="provider-api-key-summary"]').exists()).toBe(false)
    expect(chatgpt.wrapper.find('[data-testid="provider-connection-edit"]').exists()).toBe(false)
    expect(chatgpt.wrapper.findComponent({ name: 'ChatGPTAuth' }).exists()).toBe(true)
    chatgpt.wrapper.unmount()

    const { wrapper } = await setup(
      createProvider({ id: 'github-copilot', apiType: 'github-copilot', apiKey: '' })
    )
    expect(wrapper.find('[data-testid="provider-api-key-summary"]').exists()).toBe(false)
    await openEditor(wrapper)
    expect(wrapper.find('[data-testid="provider-api-key-input"]').exists()).toBe(false)
  })

  it('shows Grok OAuth only for xAI endpoints while retaining the API key fallback', async () => {
    const { wrapper } = await setup(
      createProvider({ id: 'grok', apiType: 'grok', baseUrl: 'https://api.x.ai/v1' })
    )
    expect(wrapper.findComponent({ name: 'GrokOAuth' }).exists()).toBe(true)
    expect(wrapper.get('[data-testid="provider-api-key-summary"]').exists()).toBe(true)

    await wrapper.setProps({
      provider: { ...wrapper.props('provider'), baseUrl: 'https://compatible.example/v1' }
    })
    expect(wrapper.findComponent({ name: 'GrokOAuth' }).exists()).toBe(false)
  })

  const setupTokenDance = async () => {
    const baseUrl = 'https://tokendance.space/gateway/v1'
    const mounted = await setup(
      createProvider({ id: 'tokendance', apiType: 'openai-completions', apiKey: '', baseUrl })
    )
    await mounted.wrapper.setProps({
      providerWebsites: { ...mounted.wrapper.props('providerWebsites'), defaultBaseUrl: baseUrl }
    })
    return mounted
  }

  it('offers browser key creation only on an empty official TokenDance connection', async () => {
    const { wrapper, oauthClient } = await setupTokenDance()
    const connect = '[data-testid="tokendance-connect"]'
    await wrapper.get(connect).trigger('click')
    await flushPromises()
    expect(oauthClient.connectTokenDance).toHaveBeenCalledOnce()
    expect(wrapper.emitted('oauth-success')).toHaveLength(1)
    const provider = wrapper.props('provider')
    await wrapper.setProps({ provider: { ...provider, apiKey: 'existing-key' } })
    expect(wrapper.find(connect).exists()).toBe(false)
    await wrapper.setProps({ provider: { ...provider, baseUrl: 'https://example.invalid/v1' } })
    expect(wrapper.find(connect).exists()).toBe(false)
    await openEditor(wrapper)
    expect(wrapper.find('[data-testid="provider-api-url-input"]').exists()).toBe(true)
  })

  it.each(['cancel', 'leave'])(
    'cancels browser authorization on %s and ignores late success',
    async (action) => {
      const { wrapper, oauthClient } = await setupTokenDance()
      const pending = Promise.withResolvers<boolean>()
      oauthClient.connectTokenDance.mockReturnValueOnce(pending.promise)
      await wrapper.get('[data-testid="tokendance-connect"]').trigger('click')
      if (action === 'cancel')
        await wrapper.get('[data-testid="tokendance-cancel"]').trigger('click')
      else wrapper.unmount()
      expect(oauthClient.cancelTokenDanceConnect).toHaveBeenCalledOnce()
      pending.resolve(true)
      await flushPromises()
      expect(wrapper.emitted('oauth-success')).toBeUndefined()
      expect(wrapper.emitted('oauth-error')).toBeUndefined()
    }
  )

  it('shows a failure if another TokenDance connection prevents a new request', async () => {
    const { wrapper, oauthClient } = await setupTokenDance()
    oauthClient.connectTokenDance.mockResolvedValueOnce(false)
    await wrapper.get('[data-testid="tokendance-connect"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('settings.provider.loginFailed')
  })

  it('keeps authorization failures generic and allows a retry', async () => {
    const { wrapper, oauthClient } = await setupTokenDance()
    oauthClient.connectTokenDance.mockRejectedValueOnce(new Error('sensitive upstream text'))
    await wrapper.get('[data-testid="tokendance-connect"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).not.toContain('sensitive upstream text')
    expect(wrapper.emitted('oauth-error')).toEqual([['settings.provider.loginFailed']])
    await wrapper.get('[data-testid="tokendance-connect"]').trigger('click')
    await flushPromises()
    expect(wrapper.emitted('oauth-success')).toHaveLength(1)
  })

  it('labels TokenDance funds as the account balance, separate from a key quota', async () => {
    const { wrapper, providerClient } = await setupTokenDance()
    providerClient.getKeyStatus.mockResolvedValueOnce({ limit_remaining: '¥0.162811' })
    const provider = { ...wrapper.props('provider'), apiKey: 'test-key' }
    await wrapper.setProps({ provider })
    await flushPromises()
    expect(providerClient.getKeyStatus).toHaveBeenCalledWith('tokendance')
    expect(wrapper.text()).toContain('settings.provider.keyStatus.accountBalance')
    expect(wrapper.text()).toContain('¥0.162811')

    await wrapper.setProps({ provider: { ...provider, baseUrl: 'https://example.invalid/v1' } })
    await flushPromises()
    expect(providerClient.getKeyStatus).toHaveBeenCalledOnce()
    expect(wrapper.text()).not.toContain('¥0.162811')
  })

  it('redacts key-status failures and clears them after credentials change', async () => {
    const { wrapper, providerClient } = await setup(createProvider({ apiKey: '' }))
    providerClient.getKeyStatus.mockRejectedValueOnce(
      new Error("Error invoking remote method 'route': Error: 401 invalid secret-fake-key")
    )
    await wrapper.setProps({ provider: createProvider({ apiKey: 'secret-fake-key' }) })
    await flushPromises()

    expect(wrapper.get('[data-testid="provider-key-status-error"]').text()).toContain('401')
    expect(wrapper.text()).not.toContain('secret-fake-key')
    expect(wrapper.text()).not.toContain('invoking remote method')

    providerClient.getKeyStatus.mockResolvedValueOnce({ usage: '$1' })
    await wrapper.setProps({ provider: createProvider({ apiKey: 'other-fake-key' }) })
    await flushPromises()
    expect(wrapper.find('[data-testid="provider-key-status-error"]').exists()).toBe(false)
    expect(wrapper.text()).toContain('$1')
  })
})
