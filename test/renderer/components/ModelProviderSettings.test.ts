import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { computed, defineComponent, reactive, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'

const TEST_TIMEOUT_MS = 20000

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const inputStub = defineComponent({
  name: 'Input',
  props: {
    modelValue: {
      type: String,
      default: ''
    }
  },
  emits: ['update:modelValue'],
  template:
    '<input :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />'
})

const draggableStub = defineComponent({
  name: 'draggable',
  props: {
    modelValue: {
      type: Array,
      default: () => []
    },
    itemKey: {
      type: String,
      default: 'id'
    }
  },
  template:
    '<div><slot v-for="element in modelValue" name="item" :element="element" :key="element[itemKey] ?? element.id" /></div>'
})

const waitForGuideTargetSync = async () => {
  await flushPromises()
  await new Promise<void>((resolve) => {
    if (typeof requestAnimationFrame === 'function') {
      requestAnimationFrame(() => resolve())
      return
    }

    resolve()
  })
  await flushPromises()
}

const setup = async (options?: {
  routeProviderId?: string | undefined
  guideCurrentStepId?: string | null
  visibleGuideStepId?: string | null
  initialProviderModels?: Array<{
    providerId: string
    models: Array<{ id: string; enabled?: boolean }>
  }>
  providers?: Array<{
    id: string
    name: string
    apiType: string
    apiKey: string
    baseUrl: string
    enable: boolean
    custom?: boolean
  }>
}) => {
  vi.resetModules()
  const routeProviderId =
    options && 'routeProviderId' in options ? options.routeProviderId : 'anthropic'
  const guideCurrentStepId = options?.guideCurrentStepId ?? null
  const visibleGuideStepId = options?.visibleGuideStepId ?? null
  const route = reactive({
    params: {
      providerId: routeProviderId
    },
    query: {} as Record<string, string>
  })

  const provider = {
    id: 'anthropic',
    name: 'Anthropic',
    apiType: 'anthropic',
    apiKey: 'test-key',
    baseUrl: 'https://api.anthropic.com',
    enable: true
  }
  const providers = options?.providers ?? [provider]
  const providerStore = reactive({
    providers,
    sortedProviders: providers,
    configuredProviders: computed(() =>
      providers.filter(
        (provider: { enable: boolean; apiKey: string; custom?: boolean }) =>
          provider.enable || Boolean(provider.apiKey) || Boolean(provider.custom)
      )
    ),
    isProviderConfigured: (providerId: string) =>
      providers.some(
        (provider: { id: string; enable: boolean; apiKey: string; custom?: boolean }) =>
          provider.id === providerId &&
          (provider.enable || Boolean(provider.apiKey) || Boolean(provider.custom))
      ),
    getProviderHealth: () => ({ status: 'not_checked' }),
    removeProvider: vi.fn().mockResolvedValue(undefined),
    initialized: ref(true),
    ensureInitialized: vi.fn().mockResolvedValue(undefined),
    refreshProviders: vi.fn().mockResolvedValue(undefined),
    updateProviderConfig: vi.fn().mockResolvedValue(undefined),
    updateProviderApi: vi.fn().mockResolvedValue(undefined),
    updateProviderStatus: vi.fn().mockResolvedValue(undefined),
    addCustomProvider: vi.fn().mockResolvedValue(undefined),
    updateProvidersOrder: vi.fn().mockResolvedValue(undefined),
    defaultProviders: []
  })

  const modelStore = reactive({
    allProviderModels: options?.initialProviderModels ?? [
      {
        providerId: 'anthropic',
        models: [{ id: 'claude-sonnet', providerId: 'anthropic', enabled: false }]
      }
    ],
    customModels: [],
    refreshAllModels: vi.fn().mockResolvedValue(undefined),
    refreshProviderModels: vi.fn().mockResolvedValue(undefined),
    ensureProviderModelsReady: vi.fn().mockResolvedValue(undefined)
  })

  const router = {
    push: vi.fn(
      async ({
        params,
        query
      }: {
        params?: Record<string, string>
        query?: Record<string, string>
      }) => {
        route.params.providerId = params?.providerId
        route.query = query ?? {}
      }
    ),
    replace: vi.fn(),
    hasRoute: vi.fn(() => false)
  }
  const completeStep = vi.fn().mockResolvedValue({
    status: 'active',
    currentStepId: 'mcp',
    steps: []
  })
  const stepState =
    guideCurrentStepId === 'provider-model'
      ? { id: 'provider-model', status: 'pending', required: false }
      : guideCurrentStepId === 'provider-api-key'
        ? { id: 'provider-api-key', status: 'pending', required: false }
        : guideCurrentStepId === 'select-provider'
          ? { id: 'select-provider', status: 'pending', required: true }
          : { id: 'provider-api-key', status: 'completed', required: false }

  vi.doMock('@/stores/providerStore', () => ({
    useProviderStore: () => providerStore
  }))
  vi.doMock('@/stores/modelStore', () => ({
    useModelStore: () => modelStore
  }))
  vi.doMock('@/stores/theme', () => ({
    useThemeStore: () => ({ isDark: false })
  }))
  vi.doMock('@/stores/language', () => ({
    useLanguageStore: () => ({ dir: 'ltr' })
  }))
  vi.doMock('@/composables/useGuidedOnboardingStep', () => ({
    useGuidedOnboardingStep: (stepId: string) => ({
      onboardingState: ref(null),
      currentStepId: ref(guideCurrentStepId),
      stepState: ref(stepId === guideCurrentStepId ? stepState : null),
      showGuide: ref(stepId === visibleGuideStepId),
      stepIndex: ref(1),
      totalSteps: ref(6),
      canGoPrevious: ref(true),
      dismissGuide: vi.fn(),
      completeStep,
      skipStep: vi.fn().mockResolvedValue(null),
      activatePreviousStep: vi.fn().mockResolvedValue(null),
      forceComplete: vi.fn().mockResolvedValue(null)
    })
  }))
  vi.doMock('@api/WindowClient', () => ({
    createWindowClient: () => ({
      focusMainWindow: vi.fn().mockResolvedValue(true),
      resumeGuidedOnboarding: vi.fn().mockResolvedValue({ requested: true, focused: true })
    })
  }))
  vi.doMock('../../../src/renderer/settings/components/ModelProviderSettingsDetail.vue', () => ({
    default: defineComponent({
      name: 'ModelProviderSettingsDetail',
      props: {
        provider: {
          type: Object,
          required: true
        }
      },
      emits: ['provider-configured', 'provider-model-enabled'],
      setup(props) {
        const providerModels = computed(
          () =>
            modelStore.allProviderModels.find(
              (entry: { providerId: string }) => entry.providerId === props.provider.id
            )?.models ?? []
        )

        return {
          providerModels
        }
      },
      template: `
        <div data-testid="generic-detail">
          <button data-testid="provider-connection-edit" type="button">Update key</button>
          <button data-testid="generic-detail-complete" @click="$emit('provider-configured')">
            complete
          </button>
          <button data-testid="provider-models-section" type="button">models</button>
          <button
            v-for="model in providerModels"
            :key="model.id"
            :data-testid="'provider-model-toggle-' + provider.id + '-' + model.id"
            type="button"
            @click="$emit('provider-model-enabled')"
          >
            {{ model.id }}
          </button>
        </div>
      `
    })
  }))
  vi.doMock('../../../src/renderer/settings/components/OllamaProviderSettingsDetail.vue', () => ({
    default: defineComponent({
      name: 'OllamaProviderSettingsDetail',
      props: {
        provider: {
          type: Object,
          required: true
        }
      },
      emits: ['provider-configured', 'provider-model-enabled'],
      setup(props) {
        return {
          provider: props.provider
        }
      },
      template: `
        <div data-testid="ollama-detail">
          <input data-testid="provider-api-key-input" />
          <button data-testid="ollama-detail-complete" type="button" @click="$emit('provider-configured')">
            complete
          </button>
          <button
            :data-testid="'provider-model-toggle-' + provider.id + '-deepseek-r1'"
            type="button"
            @click="$emit('provider-model-enabled')"
          >
            model
          </button>
        </div>
      `
    })
  }))
  vi.doMock('../../../src/renderer/settings/components/BedrockProviderSettingsDetail.vue', () => ({
    default: defineComponent({
      name: 'BedrockProviderSettingsDetail',
      template: '<div data-testid="bedrock-detail" />'
    })
  }))
  vi.doMock('../../../src/renderer/settings/components/ProviderCatalog.vue', () => ({
    default: defineComponent({
      name: 'ProviderCatalog',
      emits: ['select'],
      template: `
        <div data-testid="provider-catalog">
          <button
            v-for="provider in providers"
            :key="provider.id"
            :data-testid="'catalog-select-' + provider.id"
            type="button"
            @click="$emit('select', provider.id)"
          >
            {{ provider.id }}
          </button>
        </div>
      `,
      setup() {
        return { providers: providerStore.providers }
      }
    })
  }))
  vi.doMock('../../../src/renderer/settings/components/AddProviderFlow.vue', () => ({
    default: defineComponent({
      name: 'AddProviderFlow',
      emits: ['cancel', 'created'],
      template: '<div data-testid="add-provider-flow" />'
    })
  }))
  vi.doMock('@/components/icons/ModelIcon.vue', () => ({
    default: defineComponent({
      name: 'ModelIcon',
      template: '<div />'
    })
  }))
  vi.doMock('vue-router', () => ({
    useRoute: () => route,
    useRouter: () => router
  }))
  vi.doMock('@vueuse/core', () => ({
    refDebounced: (value: unknown) => value,
    reactiveOmit: (value: Record<string, unknown>) => value
  }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string) => key
    })
  }))

  const ModelProviderSettings = (
    await import('../../../src/renderer/settings/components/ModelProviderSettings.vue')
  ).default

  const wrapper = mount(ModelProviderSettings, {
    attachTo: document.body,
    global: {
      stubs: {
        ScrollArea: passthrough('ScrollArea'),
        Input: inputStub,
        DcButton: passthrough('Button'),
        Badge: passthrough('Badge'),
        Switch: passthrough('Switch'),
        GuidedOnboardingOverlay: defineComponent({
          name: 'GuidedOnboardingOverlay',
          props: {
            visible: {
              type: Boolean,
              default: false
            },
            targetEl: {
              type: Object,
              default: null
            }
          },
          setup(props) {
            const getTargetTestId = () =>
              (props.targetEl as HTMLElement | null)?.getAttribute('data-testid') ?? ''

            return {
              getTargetTestId
            }
          },
          template:
            '<div v-if="visible" data-testid="guided-overlay" :data-target-testid="getTargetTestId()"></div>'
        }),
        Icon: true,
        draggable: draggableStub,
        DropdownMenu: passthrough('DropdownMenu'),
        DropdownMenuTrigger: passthrough('DropdownMenuTrigger'),
        DropdownMenuContent: passthrough('DropdownMenuContent'),
        DropdownMenuSeparator: true,
        DcDropdownActionItem: defineComponent({
          name: 'DcDropdownActionItem',
          props: { label: { type: String, default: '' } },
          emits: ['select'],
          template: '<button type="button" @click="$emit(\'select\')">{{ label }}</button>'
        }),
        DcConfirmDialog: defineComponent({
          name: 'DcConfirmDialog',
          props: { open: { type: Boolean, default: false } },
          emits: ['update:open', 'confirm'],
          template:
            '<div v-if="open" data-testid="delete-provider-dialog"><button data-testid="confirm-delete-provider" @click="$emit(\'confirm\')" /></div>'
        }),
        TooltipProvider: passthrough('TooltipProvider'),
        Tooltip: passthrough('Tooltip'),
        TooltipTrigger: passthrough('TooltipTrigger'),
        TooltipContent: passthrough('TooltipContent'),
        AnthropicProviderSettingsDetail: defineComponent({
          name: 'AnthropicProviderSettingsDetail',
          template: '<div data-testid="anthropic-detail" />'
        })
      }
    }
  })

  await waitForGuideTargetSync()

  return { wrapper, router, completeStep, modelStore, route, providerStore }
}

describe('ModelProviderSettings', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    document.body.innerHTML = ''
  })

  afterEach(() => {
    document.body.innerHTML = ''
  })

  it.each(['menu', 'drag'])(
    'preserves hidden provider positions during a filtered %s move',
    async (input) => {
      const providers = ['A', 'B', 'C', 'catalog'].map((id) => ({
        id,
        name: id === 'A' || id === 'C' ? `Matching ${id}` : id,
        apiType: 'openai',
        apiKey: '',
        baseUrl: '',
        enable: id !== 'catalog'
      }))
      const { wrapper, providerStore } = await setup({ providers, routeProviderId: 'A' })
      await wrapper.get('input[placeholder="settings.provider.search"]').setValue('Matching')
      expect(wrapper.find('[data-provider-id="B"]').exists()).toBe(false)

      if (input === 'menu') {
        const row = wrapper.get('[data-provider-id="C"]')
        await row
          .findAll('button')
          .find((button) => button.text() === 'settings.environments.actions.moveUp')!
          .trigger('click')
      } else {
        wrapper
          .getComponent(draggableStub)
          .vm.$emit('update:modelValue', [providers[2], providers[0]])
      }
      await flushPromises()
      expect(providerStore.updateProvidersOrder).toHaveBeenCalledWith([
        providers[2],
        providers[1],
        providers[0],
        providers[3]
      ])
    },
    TEST_TIMEOUT_MS
  )

  it('opens the catalog view from Browse all providers and selects an entry', async () => {
    const { wrapper, router, route } = await setup()

    await wrapper.get('[data-testid="provider-browse-all"]').trigger('click')
    await flushPromises()

    expect(router.push).toHaveBeenCalledWith(
      expect.objectContaining({
        name: 'settings-provider',
        query: { view: 'catalog' }
      })
    )
    expect(wrapper.find('[data-testid="provider-catalog"]').exists()).toBe(true)

    await wrapper.get('[data-testid="catalog-select-anthropic"]').trigger('click')
    await flushPromises()

    expect(route.params.providerId).toBe('anthropic')
    expect(wrapper.find('[data-testid="provider-catalog"]').exists()).toBe(false)
  })

  it('auto-continues onboarding when the ollama provider is configured', async () => {
    const { wrapper, router, completeStep } = await setup({
      routeProviderId: 'ollama',
      guideCurrentStepId: 'provider-api-key',
      visibleGuideStepId: 'provider-api-key',
      providers: [
        {
          id: 'ollama',
          name: 'Ollama',
          apiType: 'ollama',
          apiKey: 'test-key',
          baseUrl: 'http://127.0.0.1:11434',
          enable: true
        },
        {
          id: 'anthropic',
          name: 'Anthropic',
          apiType: 'anthropic',
          apiKey: 'test-key',
          baseUrl: 'https://api.anthropic.com',
          enable: true
        }
      ],
      initialProviderModels: [
        {
          providerId: 'ollama',
          models: [{ id: 'deepseek-r1', providerId: 'ollama', enabled: false }]
        }
      ]
    })

    expect(wrapper.get('[data-testid="guided-overlay"]').attributes('data-target-testid')).toBe(
      'provider-api-key-input'
    )

    await wrapper.get('[data-testid="ollama-detail-complete"]').trigger('click')
    await flushPromises()

    expect(completeStep).toHaveBeenCalledTimes(1)
    expect(router.push).toHaveBeenCalledWith({
      name: 'settings-mcp'
    })
  })

  it('ignores Enter and Escape keydown events during IME composition when renaming a custom provider', async () => {
    const { wrapper, providerStore } = await setup({
      routeProviderId: 'custom-1',
      providers: [
        {
          id: 'custom-1',
          name: 'Custom Provider',
          apiType: 'openai',
          apiKey: 'test-key',
          baseUrl: 'https://example.com',
          enable: true,
          custom: true
        }
      ]
    })

    const row = wrapper.get('[data-provider-id="custom-1"]')
    const renameButton = row
      .findAll('button')
      .find((button) => button.text() === 'settings.provider.menu.rename')
    expect(renameButton).toBeDefined()
    await renameButton!.trigger('click')
    await flushPromises()

    const input = wrapper.get('input[aria-label="settings.provider.menu.rename"]')
    await input.setValue('自定义服务商')

    await input.trigger('keydown', { key: 'Enter', isComposing: true })
    await flushPromises()
    expect(providerStore.updateProviderConfig).not.toHaveBeenCalled()
    expect(wrapper.find('input[aria-label="settings.provider.menu.rename"]').exists()).toBe(true)

    await input.trigger('keydown', { key: 'Enter', keyCode: 229 })
    await flushPromises()
    expect(providerStore.updateProviderConfig).not.toHaveBeenCalled()
    expect(wrapper.find('input[aria-label="settings.provider.menu.rename"]').exists()).toBe(true)

    await input.trigger('keydown', { key: 'Escape', isComposing: true })
    await flushPromises()
    expect(wrapper.find('input[aria-label="settings.provider.menu.rename"]').exists()).toBe(true)

    await input.trigger('keydown', { key: 'Enter', isComposing: false })
    await flushPromises()
    expect(providerStore.updateProviderConfig).toHaveBeenCalledTimes(1)
    expect(providerStore.updateProviderConfig).toHaveBeenCalledWith('custom-1', {
      name: '自定义服务商'
    })
    expect(wrapper.find('input[aria-label="settings.provider.menu.rename"]').exists()).toBe(false)
  })
})
