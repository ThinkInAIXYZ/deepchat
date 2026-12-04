import { beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, reactive } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'

const notifyRenderer = vi.hoisted(() => vi.fn())

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const buttonStub = defineComponent({
  name: 'Button',
  props: { disabled: { type: Boolean, default: false } },
  emits: ['click'],
  template: '<button :disabled="disabled" @click="$emit(\'click\')"><slot /></button>'
})

const AlertDialogStub = defineComponent({
  name: 'AlertDialog',
  props: { open: { type: Boolean, default: false } },
  template: '<div v-if="open"><slot /></div>'
})

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((next, fail) => {
    resolve = next
    reject = fail
  })
  return { promise, resolve, reject }
}

const createKnowledgeConfig = (id: string) => ({
  id,
  description: 'Local docs',
  embedding: {
    providerId: 'openai',
    modelId: 'text-embedding-3-small'
  },
  dimensions: 1536,
  normalized: true,
  fragmentsNumber: 6,
  enabled: true
})

async function setup(options: { setRejects?: boolean } = {}) {
  vi.resetModules()

  const configClient = {
    getKnowledgeConfigs: vi.fn().mockResolvedValue([createKnowledgeConfig('knowledge-1')]),
    setKnowledgeConfigs: options.setRejects
      ? vi.fn().mockRejectedValue(new Error('save failed'))
      : vi.fn().mockResolvedValue([])
  }
  const mcpStore = reactive({
    mcpEnabled: true,
    config: {
      mcpServers: {
        builtinKnowledge: {
          enabled: true
        }
      }
    },
    serverStatuses: {
      builtinKnowledge: true
    },
    toggleServer: vi.fn().mockResolvedValue(true),
    updateServer: vi.fn().mockResolvedValue(true)
  })
  const providerClient = {
    getEmbeddingDimensions: vi.fn().mockResolvedValue({
      data: {
        dimensions: 1536,
        normalized: true
      }
    })
  }
  const knowledgeClient = {
    getSupportedLanguages: vi.fn().mockResolvedValue(['markdown']),
    getSeparatorsForLanguage: vi.fn().mockResolvedValue(['\n\n', '\n', ' ', ''])
  }

  vi.doMock('@api/ConfigClient', () => ({
    createConfigClient: () => configClient
  }))
  vi.doMock('@api/ProviderClient', () => ({
    createProviderClient: () => providerClient
  }))
  vi.doMock('@api/KnowledgeClient', () => ({
    createKnowledgeClient: () => knowledgeClient
  }))
  vi.doMock('@/stores/mcp', () => ({
    useMcpStore: () => mcpStore
  }))
  vi.doMock('@/stores/modelStore', () => ({
    useModelStore: () => ({
      enabledModels: [
        {
          providerId: 'openai',
          models: [
            {
              id: 'text-embedding-3-small',
              name: 'Embedding Small',
              enabled: true
            }
          ]
        }
      ]
    })
  }))
  vi.doMock('@/stores/theme', () => ({
    useThemeStore: () => ({})
  }))
  vi.doMock('@renderer-notifications/rendererNotificationPort', () => ({
    notifyRenderer
  }))
  vi.doMock('../../../src/renderer/settings/services/settingsLeaveGuard', () => ({
    settingsLeaveGuard: {
      register: () => ({
        setRisk: vi.fn(),
        release: vi.fn()
      })
    }
  }))
  vi.doMock('vue-router', () => ({
    useRoute: () => reactive({ query: {} })
  }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string) => key
    })
  }))

  const BuiltinKnowledgeSettings = (
    await import('../../../src/renderer/settings/components/BuiltinKnowledgeSettings.vue')
  ).default

  const wrapper = mount(BuiltinKnowledgeSettings, {
    global: {
      mocks: {
        $t: (key: string) => key
      },
      stubs: {
        Icon: true,
        DcButton: buttonStub,
        Switch: true,
        Input: true,
        Label: true,
        Slider: true,
        ModelSelect: true,
        ModelIcon: true,
        ScrollArea: passthrough('ScrollArea'),
        Collapsible: passthrough('Collapsible'),
        CollapsibleContent: passthrough('CollapsibleContent'),
        Dialog: passthrough('Dialog'),
        DialogContent: passthrough('DialogContent'),
        DialogHeader: passthrough('DialogHeader'),
        DialogTitle: passthrough('DialogTitle'),
        DialogFooter: passthrough('DialogFooter'),
        DialogDescription: passthrough('DialogDescription'),
        AlertDialog: AlertDialogStub,
        AlertDialogAction: buttonStub,
        AlertDialogAsyncAction: buttonStub,
        AlertDialogCancel: buttonStub,
        AlertDialogContent: passthrough('AlertDialogContent'),
        AlertDialogDescription: passthrough('AlertDialogDescription'),
        AlertDialogFooter: passthrough('AlertDialogFooter'),
        AlertDialogHeader: passthrough('AlertDialogHeader'),
        AlertDialogTitle: passthrough('AlertDialogTitle'),
        AlertDialogTrigger: passthrough('AlertDialogTrigger'),
        Spinner: passthrough('Spinner'),
        Popover: passthrough('Popover'),
        PopoverContent: passthrough('PopoverContent'),
        PopoverTrigger: passthrough('PopoverTrigger'),
        Tooltip: passthrough('Tooltip'),
        TooltipContent: passthrough('TooltipContent'),
        TooltipProvider: passthrough('TooltipProvider'),
        TooltipTrigger: passthrough('TooltipTrigger'),
        Accordion: passthrough('Accordion'),
        AccordionContent: passthrough('AccordionContent'),
        AccordionItem: passthrough('AccordionItem'),
        AccordionTrigger: passthrough('AccordionTrigger')
      }
    }
  })
  await flushPromises()

  return {
    wrapper,
    configClient,
    providerClient,
    knowledgeClient,
    mcpStore,
    notifyRenderer
  }
}

describe('BuiltinKnowledgeSettings', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('toggles from the header and chevron without coupling the enable switch', async () => {
    const { wrapper } = await setup()
    const toggle = wrapper.get('button[aria-expanded]')
    const header = toggle.element.parentElement!
    const chevron = header.querySelector('icon-stub[icon="lucide:chevron-down"]')!
    chevron.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    await flushPromises()
    expect(toggle.attributes('aria-expanded')).toBe('true')
    await toggle.trigger('click')
    expect(toggle.attributes('aria-expanded')).toBe('false')
    header.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    await flushPromises()
    expect(toggle.attributes('aria-expanded')).toBe('true')
    header.querySelector('switch-stub')!.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    await flushPromises()
    expect(toggle.attributes('aria-expanded')).toBe('true')
  })

  it('keeps built-in config removal pending and retries failures in its confirmation', async () => {
    const { wrapper, configClient, notifyRenderer } = await setup()
    const pending = deferred<unknown[]>()
    configClient.setKnowledgeConfigs.mockReturnValueOnce(pending.promise)
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)

    await wrapper.get('[data-testid="builtin-knowledge-remove-trigger"]').trigger('click')
    await wrapper.get('[data-testid="builtin-knowledge-remove-confirm"]').trigger('click')
    await flushPromises()

    expect(
      wrapper.get('[data-testid="builtin-knowledge-remove-confirm"]').attributes('disabled')
    ).toBeDefined()
    expect(
      wrapper.get('[data-testid="builtin-knowledge-remove-cancel"]').attributes('disabled')
    ).toBeDefined()
    expect(wrapper.find('[data-testid="builtin-knowledge-remove-spinner"]').exists()).toBe(true)

    pending.reject(new Error('secret config failure'))
    await flushPromises()

    expect(wrapper.find('[data-testid="builtin-knowledge-remove-confirm"]').exists()).toBe(true)
    expect((wrapper.vm as any).builtinConfigs).toHaveLength(1)
    expect(notifyRenderer).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: 'error',
        code: 'settings.knowledgeBase.builtin.remove.failed',
        title: 'common.error.operationFailed'
      })
    )

    ;(wrapper.vm as any).knowledgeOperation.retry()
    await flushPromises()

    expect(configClient.setKnowledgeConfigs).toHaveBeenCalledTimes(2)
    expect((wrapper.vm as any).builtinConfigs).toEqual([])
    expect(wrapper.find('[data-testid="builtin-knowledge-remove-confirm"]').exists()).toBe(false)
    consoleError.mockRestore()
    wrapper.unmount()
  })

  it('reuses detected dimensions when retrying only the persistence step', async () => {
    const { wrapper, configClient, providerClient } = await setup()
    const vm = wrapper.vm as any
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    configClient.setKnowledgeConfigs.mockRejectedValueOnce(new Error('first save failed'))
    vm.builtinConfigs = []
    vm.isEditing = false
    vm.isBuiltinConfigDialogOpen = true
    vm.autoDetectDimensionsSwitch = true
    vm.fragmentsNumber = [6]
    vm.editingBuiltinConfig = {
      ...createKnowledgeConfig('knowledge-2'),
      dimensions: Number.NaN
    }

    await vm.saveBuiltinConfig()
    vm.knowledgeOperation.retry()
    await flushPromises()

    expect(providerClient.getEmbeddingDimensions).toHaveBeenCalledTimes(1)
    expect(configClient.setKnowledgeConfigs).toHaveBeenCalledTimes(2)
    expect(vm.isBuiltinConfigDialogOpen).toBe(false)
    consoleError.mockRestore()
    wrapper.unmount()
  })

  it('rejects partially valid separator syntax without persisting the draft', async () => {
    const { wrapper, configClient } = await setup()
    const vm = wrapper.vm as any
    vm.builtinConfigs = []
    vm.isEditing = false
    vm.isBuiltinConfigDialogOpen = true
    vm.autoDetectDimensionsSwitch = false
    vm.fragmentsNumber = [6]
    vm.separators = '"\\n", trailing text'
    vm.editingBuiltinConfig = createKnowledgeConfig('knowledge-2')

    await vm.saveBuiltinConfig()

    expect(configClient.setKnowledgeConfigs).not.toHaveBeenCalled()
    expect(vm.dialogValidationError).toBe('settings.knowledgeBase.invalidSeparators')
    expect(vm.isBuiltinConfigDialogOpen).toBe(true)
    wrapper.unmount()
  })

  it('loads supported separators through KnowledgeClient', async () => {
    const { wrapper, knowledgeClient } = await setup()
    const vm = wrapper.vm as any

    await vm.handleLanguageSelect('markdown')
    await flushPromises()

    expect(knowledgeClient.getSupportedLanguages).toHaveBeenCalledTimes(1)
    expect(knowledgeClient.getSeparatorsForLanguage).toHaveBeenCalledWith('markdown')
    expect(vm.separators).toBe('"\\n\\n", "\\n", " ", ""')
    wrapper.unmount()
  })

  it('keeps nested persisted config state isolated from an edit draft', async () => {
    const { wrapper } = await setup()
    const vm = wrapper.vm as any

    await vm.editBuiltinConfig(0)
    vm.editingBuiltinConfig.embedding.modelId = 'changed-before-save'

    expect(vm.builtinConfigs[0].embedding.modelId).toBe('text-embedding-3-small')
    wrapper.unmount()
  })

  it('preserves the built-in server preference when global MCP is disabled', async () => {
    const { wrapper, mcpStore } = await setup()

    mcpStore.mcpEnabled = false
    await flushPromises()

    expect(mcpStore.toggleServer).not.toHaveBeenCalled()
    expect(mcpStore.config.mcpServers.builtinKnowledge.enabled).toBe(true)
    wrapper.unmount()
  })
})
