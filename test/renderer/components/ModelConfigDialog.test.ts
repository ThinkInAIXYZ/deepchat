import { describe, expect, it, vi } from 'vitest'
import { defineComponent, nextTick, reactive, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import {
  getReasoningEffortOptions,
  getReasoningEffortDefault,
  type ReasoningPortrait
} from '../../../src/shared/types/model-db'
import { ApiEndpointType, ModelType } from '../../../src/shared/model'
import type { ModelRequestPolicy } from '../../../src/shared/modelRequestPolicy'

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const confirmDialogStub = defineComponent({
  name: 'DcConfirmDialog',
  props: {
    confirmLabel: String,
    cancelLabel: String
  },
  template:
    '<div data-testid="confirm-dialog" :data-confirm-label="confirmLabel" :data-cancel-label="cancelLabel" />'
})

type SetupOptions = {
  providerId: string
  modelId: string
  modelName: string
  providerApiType?: string
  mediaSettings?: { image: boolean; video: boolean }
  capabilityProviderId?: string
  modelConfig?: Record<string, unknown>
  reasoningPortrait?: ReasoningPortrait | null
  temperatureCapability?: boolean | undefined
  requestPolicy?: ModelRequestPolicy
  mode?: 'create' | 'edit'
  isCustomModel?: boolean
  useRealInput?: boolean
  providerModels?: Array<Record<string, unknown>>
  customModels?: Array<Record<string, unknown>>
  getModelConfig?: (...args: any[]) => Promise<Record<string, unknown>> | Record<string, unknown>
  getCapabilities?: (query: {
    providerId: string
    modelId: string
  }) => Promise<Record<string, unknown>>
}

const createDeferred = <T>() => {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((promiseResolve, promiseReject) => {
    resolve = promiseResolve
    reject = promiseReject
  })
  return { promise, resolve, reject }
}

const createCapabilityResult = (options: SetupOptions, modelId = options.modelId) => {
  const temperatureCapability =
    'temperatureCapability' in options ? options.temperatureCapability : true

  return {
    mediaSettings: options.mediaSettings ?? { image: false, video: false },
    identity: {
      providerId: options.capabilityProviderId ?? options.providerId,
      requestModelId: modelId,
      catalogMatched: false as const,
      catalogModelId: null
    },
    requestPolicy: options.requestPolicy ?? {
      temperature:
        temperatureCapability === false
          ? ({ mode: 'omit' } as const)
          : ({ mode: 'passthrough' } as const),
      topP:
        (options.capabilityProviderId ?? options.providerId) === 'anthropic' &&
        temperatureCapability === false
          ? ({ mode: 'omit' } as const)
          : ({ mode: 'passthrough' } as const),
      reasoning: { mode: 'passthrough' as const }
    },
    supportsAudioInput: false,
    supportsReasoning: options.reasoningPortrait?.supported ?? true,
    reasoningPortrait: options.reasoningPortrait ?? null,
    thinkingBudgetRange: options.reasoningPortrait?.budget ?? {},
    supportsSearch: false,
    searchDefaults: {},
    supportsTemperatureControl: temperatureCapability !== false,
    temperatureCapability,
    supportsReasoningEffort: getReasoningEffortOptions(options.reasoningPortrait).length > 0,
    reasoningEffortDefault: getReasoningEffortDefault(options.reasoningPortrait),
    supportsVerbosity: Boolean(options.reasoningPortrait?.verbosity),
    verbosityDefault: options.reasoningPortrait?.verbosity
  }
}

const setup = async (options: SetupOptions) => {
  vi.resetModules()

  const defaultModelConfig = {
    maxTokens: 4096,
    contextLength: 16000,
    temperature: 0.7,
    vision: false,
    functionCall: true,
    reasoning: true,
    type: 'chat',
    reasoningEffort: 'medium',
    verbosity: 'medium',
    ...options.modelConfig
  }
  const modelConfigStore = {
    getModelConfig: vi
      .fn()
      .mockImplementation(options.getModelConfig ?? (() => Promise.resolve(defaultModelConfig))),
    getModelConfigFresh: vi
      .fn()
      .mockImplementation(options.getModelConfig ?? (() => Promise.resolve(defaultModelConfig))),
    setModelConfig: vi.fn().mockResolvedValue(undefined),
    resetModelConfig: vi.fn().mockResolvedValue(undefined),
    invalidateModelConfig: vi.fn()
  }

  const modelStore = reactive({
    customModels: [
      {
        providerId: options.providerId,
        models: options.customModels ?? []
      }
    ],
    allProviderModels: [
      {
        providerId: options.providerId,
        models: options.providerModels ?? [{ id: options.modelId, name: options.modelName }]
      }
    ],
    addCustomModel: vi.fn().mockResolvedValue(undefined),
    saveCustomModel: vi.fn().mockResolvedValue(undefined),
    removeCustomModel: vi.fn().mockResolvedValue(undefined),
    updateCustomModel: vi.fn().mockResolvedValue(undefined),
    updateModelStatus: vi.fn().mockResolvedValue(undefined)
  })

  const providerStore = reactive({
    providers: [{ id: options.providerId, apiType: options.providerApiType ?? 'openai-compatible' }]
  })

  const defaultGetCapabilities = ({ modelId }: { providerId: string; modelId: string }) =>
    Promise.resolve(createCapabilityResult(options, modelId))
  const modelClient = {
    onModelsChanged: vi.fn(() => vi.fn()),
    getCapabilities: vi.fn().mockImplementation(options.getCapabilities ?? defaultGetCapabilities)
  }

  vi.doMock('@/stores/modelConfigStore', () => ({
    useModelConfigStore: () => modelConfigStore
  }))
  vi.doMock('@/stores/modelStore', () => ({
    useModelStore: () => modelStore
  }))
  vi.doMock('pinia', async () => {
    const actual = await vi.importActual<typeof import('pinia')>('pinia')
    return {
      ...actual,
      storeToRefs: () => ({
        customModels: ref(modelStore.customModels),
        allProviderModels: ref(modelStore.allProviderModels)
      })
    }
  })
  vi.doMock('@/stores/providerStore', () => ({
    useProviderStore: () => providerStore
  }))
  vi.doMock('@api/ModelClient', () => ({
    createModelClient: vi.fn(() => modelClient)
  }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string) => key
    })
  }))

  const ModelConfigDialog = (await import('@/components/settings/ModelConfigDialog.vue')).default
  const wrapper = mount(ModelConfigDialog, {
    props: {
      open: true,
      modelId: options.modelId,
      modelName: options.modelName,
      providerId: options.providerId,
      mode: options.mode ?? 'edit',
      isCustomModel: options.isCustomModel ?? false
    },
    global: {
      stubs: {
        Dialog: passthrough('Dialog'),
        DialogContent: passthrough('DialogContent'),
        DialogHeader: passthrough('DialogHeader'),
        DialogTitle: passthrough('DialogTitle'),
        DialogFooter: passthrough('DialogFooter'),
        AlertDialog: passthrough('AlertDialog'),
        AlertDialogAction: passthrough('AlertDialogAction'),
        AlertDialogCancel: passthrough('AlertDialogCancel'),
        AlertDialogContent: passthrough('AlertDialogContent'),
        AlertDialogDescription: passthrough('AlertDialogDescription'),
        AlertDialogFooter: passthrough('AlertDialogFooter'),
        AlertDialogHeader: passthrough('AlertDialogHeader'),
        AlertDialogTitle: passthrough('AlertDialogTitle'),
        DcConfirmDialog: confirmDialogStub,
        DcButton: passthrough('Button'),
        ...(options.useRealInput ? {} : { Input: passthrough('Input') }),
        Label: passthrough('Label'),
        Switch: passthrough('Switch'),
        Select: passthrough('Select'),
        SelectContent: passthrough('SelectContent'),
        SelectItem: passthrough('SelectItem'),
        SelectTrigger: passthrough('SelectTrigger'),
        SelectValue: passthrough('SelectValue')
      }
    }
  })

  await flushPromises()

  return { wrapper, modelConfigStore, modelStore, modelClient }
}

const typeContextLength = async (
  wrapper: Awaited<ReturnType<typeof setup>>['wrapper'],
  value: string,
  options: {
    mode?: 'digits' | 'paste'
    onStep?: (prefix: string) => Promise<void> | void
  } = {}
) => {
  const input = wrapper.find('#contextLength')
  expect(input.exists()).toBe(true)
  await input.trigger('focus')
  if (options.mode === 'paste') {
    await input.setValue(value)
    await options.onStep?.(value)
    return input
  }

  await input.setValue('')
  for (let index = 1; index <= value.length; index += 1) {
    const prefix = value.slice(0, index)
    await input.setValue(prefix)
    await options.onStep?.(prefix)
  }
  return input
}

describe('ModelConfigDialog token limits', () => {
  it.each([
    ['alibaba-token-plan', 'deepseek-v4.1-flash-1214', 1_000_000, 32_000],
    ['ollama', 'local', 12_000, 6_000]
  ] as const)(
    'fills only the missing output limit for %s',
    async (providerId, modelId, contextLength, output) => {
      const { wrapper } = await setup({
        providerId,
        modelId,
        modelName: modelId,
        getModelConfig: () => ({ contextLength })
      })

      expect(wrapper.get('#contextLength').attributes('modelvalue')).toBe(String(contextLength))
      expect(wrapper.get('#maxTokens').attributes('modelvalue')).toBe(String(output))
    }
  )
})

describe('ModelConfigDialog limit resolution for create mode', () => {
  it('keeps the resolved limits of a manually added known model', async () => {
    const { wrapper, modelConfigStore, modelStore } = await setup({
      providerId: 'new-api',
      providerApiType: 'new-api',
      modelId: '',
      modelName: '',
      mode: 'create',
      getModelConfig: () => ({ contextLength: 128_000, maxTokens: 16_384 })
    })
    const vm = wrapper.vm as any
    vm.modelIdField = 'gpt-4o-mini'
    vm.modelNameField = 'GPT-4o mini'
    await vi.waitFor(() => expect(vm.limitResolutionStatus).toBe('ready'))
    await flushPromises()

    expect(vm.config.contextLength).toBe(128_000)
    expect(vm.config.maxTokens).toBe(16_384)
    expect(modelConfigStore.getModelConfigFresh).toHaveBeenLastCalledWith(
      'gpt-4o-mini',
      'new-api',
      expect.objectContaining({ endpointType: 'openai' })
    )

    await vm.handleSave()
    expect(modelStore.saveCustomModel).toHaveBeenCalledWith(
      'new-api',
      undefined,
      expect.objectContaining({
        id: 'gpt-4o-mini',
        contextLength: 128_000,
        maxTokens: 16_384
      }),
      expect.objectContaining({
        contextLength: 128_000,
        maxTokens: 16_384
      })
    )
  })

  it.each([
    [8192, 4096],
    [32768, 16384],
    [48000, 24000]
  ] as const)(
    'derives %i output from %i when only the context is edited',
    async (contextLength, maxTokens) => {
      const { wrapper, modelStore } = await setup({
        providerId: 'ollama',
        modelId: '',
        modelName: '',
        mode: 'create',
        useRealInput: true,
        getModelConfig: () => ({
          contextLength: 1_000_000,
          maxTokens: 32_000,
          derivedMaxTokens: true
        })
      })
      const vm = wrapper.vm as any
      vm.modelIdField = 'unknown-local-model'
      vm.modelNameField = 'Unknown local model'
      await vi.waitFor(() => expect(vm.limitResolutionStatus).toBe('ready'))

      await typeContextLength(wrapper, String(contextLength))
      expect(vm.config.contextLength).toBe(contextLength)
      expect(vm.config.maxTokens).toBe(maxTokens)

      await vm.handleSave()
      expect(modelStore.saveCustomModel).toHaveBeenCalledWith(
        'ollama',
        undefined,
        expect.objectContaining({ contextLength }),
        expect.objectContaining({ contextLength, maxTokens, derivedMaxTokens: true })
      )
      expect(modelStore.saveCustomModel.mock.calls[0]![2]).not.toHaveProperty('maxTokens')
    }
  )

  it('blocks saving until a failed limit lookup is replaced by hand-filled limits', async () => {
    const { wrapper, modelStore } = await setup({
      providerId: 'new-api',
      providerApiType: 'new-api',
      modelId: '',
      modelName: '',
      mode: 'create',
      useRealInput: true,
      getModelConfig: () => Promise.reject(new Error('limits unavailable'))
    })
    const vm = wrapper.vm as any
    vm.modelIdField = 'gpt-4o-mini'
    vm.modelNameField = 'GPT-4o mini'
    await vi.waitFor(() => expect(vm.limitResolutionStatus).toBe('error'))
    expect(vm.isValid).toBe(false)

    await wrapper.find('#contextLength').setValue('128000')
    await wrapper.find('#maxTokens').setValue('16384')
    await nextTick()

    expect(vm.isValid).toBe(true)
    await vm.handleSave()
    expect(modelStore.saveCustomModel).toHaveBeenCalledTimes(1)
  })

  it('re-resolves limits when the New API endpoint changes', async () => {
    const getModelConfig = (
      _modelId: string,
      _providerId: string,
      routeOverride?: { endpointType?: string }
    ) =>
      Promise.resolve(
        routeOverride?.endpointType === 'anthropic'
          ? { contextLength: 200_000, maxTokens: 32_000 }
          : { contextLength: 128_000, maxTokens: 16_384 }
      )
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'new-api',
      providerApiType: 'new-api',
      modelId: '',
      modelName: '',
      mode: 'create',
      getModelConfig
    })
    const vm = wrapper.vm as any
    vm.modelIdField = 'gpt-4o-mini'
    vm.modelNameField = 'GPT-4o mini'
    await vi.waitFor(() => expect(vm.limitResolutionStatus).toBe('ready'))
    expect(vm.config.contextLength).toBe(128_000)

    vm.config.endpointType = 'anthropic'
    await vi.waitFor(() => expect(vm.config.contextLength).toBe(200_000))
    expect(vm.config.maxTokens).toBe(32_000)
    expect(modelConfigStore.getModelConfigFresh).toHaveBeenLastCalledWith(
      'gpt-4o-mini',
      'new-api',
      expect.objectContaining({ endpointType: 'anthropic' })
    )
  })
})

describe('ModelConfigDialog explicit limits', () => {
  it.each([
    [
      'openai',
      'gpt-4.1',
      { contextLength: 128_000, maxTokens: 65_000, isUserDefined: true },
      65_000
    ],
    [
      'custom',
      'known-small',
      { contextLength: 16_000, maxTokens: 4096, isUserDefined: true },
      4096
    ],
    ['mistral', 'voxtral-mini-latest', { contextLength: 8192, maxTokens: 8192 }, 8192]
  ] as const)(
    'preserves %s/%s output when only the timeout changes',
    async (providerId, modelId, modelConfig, expectedMaxTokens) => {
      const { wrapper, modelConfigStore } = await setup({
        providerId,
        modelId,
        modelName: modelId,
        modelConfig: { ...modelConfig }
      })
      const vm = wrapper.vm as any

      vm.config.timeout = 12_345
      await vm.handleSave()

      expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
        modelId,
        providerId,
        expect.objectContaining({
          contextLength: modelConfig.contextLength,
          maxTokens: expectedMaxTokens,
          timeout: 12_345
        })
      )
    }
  )

  it('blocks saving a hand-filled output that exceeds the context', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'openai',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1',
      useRealInput: true
    })
    const vm = wrapper.vm as any

    await wrapper.find('#maxTokens').setValue('32000')
    await wrapper.find('#contextLength').setValue('8192')
    await nextTick()

    expect(vm.isValid).toBe(false)
    expect(wrapper.text()).toContain(
      'chat.advancedSettings.validation.maxTokensWithinContextLength'
    )
    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).not.toHaveBeenCalled()
  })

  it('blocks saving when the existing model config cannot be read', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'openai',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1',
      getModelConfig: () => Promise.reject(new Error('config read failed'))
    })
    const vm = wrapper.vm as any

    expect(vm.isValid).toBe(false)
    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).not.toHaveBeenCalled()
  })
  it('ignores stale limit responses when the model ID changes back', async () => {
    const firstA = createDeferred<Record<string, unknown>>()
    const secondB = createDeferred<Record<string, unknown>>()
    const secondA = createDeferred<Record<string, unknown>>()
    const responses = [firstA.promise, secondB.promise, secondA.promise]
    const getModelConfig = () => responses.shift() ?? Promise.reject(new Error('unexpected call'))

    const { wrapper, modelConfigStore } = await setup({
      providerId: 'new-api',
      providerApiType: 'new-api',
      modelId: '',
      modelName: '',
      mode: 'create',
      getModelConfig
    })
    const vm = wrapper.vm as any
    vm.modelIdField = 'model-a'
    await vi.waitFor(() => expect(modelConfigStore.getModelConfigFresh).toHaveBeenCalledTimes(1))

    vm.modelIdField = 'model-b'
    await vi.waitFor(() => expect(modelConfigStore.getModelConfigFresh).toHaveBeenCalledTimes(2))

    vm.modelIdField = 'model-a'
    await vi.waitFor(() => expect(modelConfigStore.getModelConfigFresh).toHaveBeenCalledTimes(3))

    secondB.resolve({ contextLength: 200_000, maxTokens: 20_000 })
    firstA.resolve({ contextLength: 300_000, maxTokens: 30_000 })
    secondA.resolve({ contextLength: 128_000, maxTokens: 16_384 })
    await flushPromises()

    expect(vm.config.contextLength).toBe(128_000)
    expect(vm.config.maxTokens).toBe(16_384)
    expect(vm.limitResolutionStatus).toBe('ready')
  })

  it('re-resolves limits after a reset', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'new-api',
      providerApiType: 'new-api',
      modelId: 'gpt-4o-mini',
      modelName: 'GPT-4o mini',
      mode: 'edit',
      isCustomModel: true,
      modelConfig: { contextLength: 128_000, maxTokens: 16_384, isUserDefined: false }
    })
    const vm = wrapper.vm as any
    expect(vm.config.contextLength).toBe(128_000)
    expect(vm.config.maxTokens).toBe(16_384)

    await vm.confirmReset()

    expect(modelConfigStore.resetModelConfig).toHaveBeenCalledWith('gpt-4o-mini', 'new-api')
    expect(vm.config.contextLength).toBe(128_000)
    expect(vm.config.maxTokens).toBe(16_384)
  })
})

describe('ModelConfigDialog typed context limits', () => {
  it('keeps an explicit 4096 output while 16000 is typed to 32768', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'openai',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1',
      modelConfig: { contextLength: 16_000, maxTokens: 4096, isUserDefined: true },
      useRealInput: true
    })
    const vm = wrapper.vm as any

    await typeContextLength(wrapper, '32768', {
      onStep: () => {
        expect(vm.config.maxTokens).toBe(4096)
      }
    })
    expect(vm.config.contextLength).toBe(32_768)
    expect(vm.config.maxTokens).toBe(4096)

    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'gpt-4.1',
      'openai',
      expect.objectContaining({ contextLength: 32_768, maxTokens: 4096 })
    )
  })

  it('keeps an explicit 65000 output while 128000 is typed to 160000', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'openai',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1',
      modelConfig: { contextLength: 128_000, maxTokens: 65_000, isUserDefined: true },
      useRealInput: true
    })
    const vm = wrapper.vm as any

    await typeContextLength(wrapper, '160000', {
      onStep: () => {
        expect(vm.config.maxTokens).toBe(65_000)
      }
    })
    await vm.handleSave()

    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'gpt-4.1',
      'openai',
      expect.objectContaining({ contextLength: 160_000, maxTokens: 65_000 })
    )
  })

  it('keeps the gpt-4o-mini 16384 output when 128000 is retyped', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'new-api',
      providerApiType: 'new-api',
      modelId: 'gpt-4o-mini',
      modelName: 'GPT-4o mini',
      modelConfig: { contextLength: 128_000, maxTokens: 16_384, isUserDefined: true },
      useRealInput: true
    })
    const vm = wrapper.vm as any

    await typeContextLength(wrapper, '128000', {
      onStep: () => {
        expect(vm.config.maxTokens).toBe(16_384)
      }
    })
    await vm.handleSave()

    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'gpt-4o-mini',
      'new-api',
      expect.objectContaining({ contextLength: 128_000, maxTokens: 16_384 })
    )
  })

  it('restores a known 8192 output when an auto window is typed from 8192 to 16384', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'mistral',
      modelId: 'voxtral-mini-latest',
      modelName: 'Voxtral Mini',
      modelConfig: { contextLength: 8192, maxTokens: 8192, isUserDefined: false },
      useRealInput: true
    })
    const vm = wrapper.vm as any

    await typeContextLength(wrapper, '16384')
    expect(vm.config.contextLength).toBe(16_384)
    expect(vm.config.maxTokens).toBe(8192)

    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'voxtral-mini-latest',
      'mistral',
      expect.objectContaining({ contextLength: 16_384, maxTokens: 8192 })
    )
  })

  it('does not copy a derived output into custom model metadata', async () => {
    const { wrapper, modelStore } = await setup({
      providerId: 'ollama',
      modelId: '',
      modelName: '',
      mode: 'create',
      useRealInput: true,
      getModelConfig: () => ({
        contextLength: 1_000_000,
        maxTokens: 32_000,
        derivedMaxTokens: true
      })
    })
    const vm = wrapper.vm as any
    vm.modelIdField = 'derived-custom-model'
    vm.modelNameField = 'Derived custom model'
    await vi.waitFor(() => expect(vm.limitResolutionStatus).toBe('ready'))

    await typeContextLength(wrapper, '8192', { mode: 'paste' })
    await vm.handleSave()

    const modelPayload = modelStore.saveCustomModel.mock.calls[0]![2]
    expect(modelPayload).toMatchObject({ contextLength: 8192 })
    expect(modelPayload).not.toHaveProperty('maxTokens')
    expect(modelStore.saveCustomModel).toHaveBeenCalledWith(
      'ollama',
      undefined,
      modelPayload,
      expect.objectContaining({
        contextLength: 8192,
        maxTokens: 4096,
        derivedMaxTokens: true
      })
    )
  })

  it('keeps an explicit custom output in model metadata', async () => {
    const { wrapper, modelStore } = await setup({
      providerId: 'ollama',
      modelId: '',
      modelName: '',
      mode: 'create',
      useRealInput: true,
      getModelConfig: () => ({
        contextLength: 1_000_000,
        maxTokens: 32_000,
        derivedMaxTokens: true
      })
    })
    const vm = wrapper.vm as any
    vm.modelIdField = 'explicit-custom-model'
    vm.modelNameField = 'Explicit custom model'
    await vi.waitFor(() => expect(vm.limitResolutionStatus).toBe('ready'))

    const outputInput = wrapper.find('#maxTokens')
    await outputInput.trigger('focus')
    await outputInput.setValue('4096')
    await outputInput.trigger('blur')
    await vm.handleSave()

    const modelPayload = modelStore.saveCustomModel.mock.calls[0]![2]
    expect(modelPayload).toMatchObject({ contextLength: 1_000_000, maxTokens: 4096 })
    const configPayload = modelStore.saveCustomModel.mock.calls[0]![3]
    expect(configPayload.maxTokens).toBe(4096)
    expect(configPayload).not.toHaveProperty('derivedMaxTokens')
  })

  it.each(['digits', 'paste'] as const)(
    'derives 4096 for an unknown model first set to 8192 via %s',
    async (mode) => {
      const { wrapper, modelConfigStore } = await setup({
        providerId: 'ollama',
        modelId: 'unknown-local-model',
        modelName: 'Unknown local model',
        modelConfig: {
          contextLength: 1_000_000,
          maxTokens: 32_000,
          derivedMaxTokens: true,
          isUserDefined: false
        },
        useRealInput: true
      })
      const vm = wrapper.vm as any

      await typeContextLength(wrapper, '8192', { mode })
      expect(vm.config.contextLength).toBe(8192)
      expect(vm.config.maxTokens).toBe(4096)

      await vm.handleSave()
      expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
        'unknown-local-model',
        'ollama',
        expect.objectContaining({ contextLength: 8192, maxTokens: 4096 })
      )
    }
  )

  it('reloads the saved 8192 / 4096 pair after an auto window is saved', async () => {
    const first = await setup({
      providerId: 'ollama',
      modelId: 'unknown-local-model',
      modelName: 'Unknown local model',
      modelConfig: {
        contextLength: 1_000_000,
        maxTokens: 32_000,
        derivedMaxTokens: true,
        isUserDefined: false
      },
      useRealInput: true
    })
    const firstVm = first.wrapper.vm as any

    await typeContextLength(first.wrapper, '8192')
    await firstVm.handleSave()
    const saved = first.modelConfigStore.setModelConfig.mock.calls.at(-1)![2]
    first.wrapper.unmount()

    const second = await setup({
      providerId: 'ollama',
      modelId: 'unknown-local-model',
      modelName: 'Unknown local model',
      modelConfig: { ...saved, isUserDefined: true },
      useRealInput: true
    })

    expect((second.wrapper.get('#contextLength').element as HTMLInputElement).value).toBe('8192')
    expect((second.wrapper.get('#maxTokens').element as HTMLInputElement).value).toBe('4096')
    expect((second.wrapper.vm as any).config.maxTokens).toBe(4096)
  })

  it('restores the original auto output when the baseline window is retyped', async () => {
    const { wrapper } = await setup({
      providerId: 'ollama',
      modelId: 'unknown-local-model',
      modelName: 'Unknown local model',
      modelConfig: {
        contextLength: 1_000_000,
        maxTokens: 32_000,
        derivedMaxTokens: true,
        isUserDefined: false
      },
      useRealInput: true
    })
    const vm = wrapper.vm as any

    await typeContextLength(wrapper, '8192')
    expect(vm.config.maxTokens).toBe(4096)
    await typeContextLength(wrapper, '1000000')
    expect(vm.config.contextLength).toBe(1_000_000)
    expect(vm.config.maxTokens).toBe(32_000)
  })

  it('keeps an explicit 65000 output when a pasted 48000 window conflicts', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'openai',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1',
      modelConfig: { contextLength: 128_000, maxTokens: 65_000, isUserDefined: true },
      useRealInput: true
    })
    const vm = wrapper.vm as any

    await typeContextLength(wrapper, '48000', { mode: 'paste' })
    expect(vm.config.maxTokens).toBe(65_000)
    expect(vm.isValid).toBe(false)
    expect(wrapper.text()).toContain(
      'chat.advancedSettings.validation.maxTokensWithinContextLength'
    )

    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).not.toHaveBeenCalled()
  })

  it('keeps an explicit 4096 output through a backspace correction', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'openai',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1',
      modelConfig: { contextLength: 16_000, maxTokens: 4096, isUserDefined: true },
      useRealInput: true
    })
    const vm = wrapper.vm as any
    const input = wrapper.find('#contextLength')

    await input.setValue('32769')
    expect(vm.config.maxTokens).toBe(4096)
    await input.setValue('32768')
    expect(vm.config.contextLength).toBe(32_768)
    expect(vm.config.maxTokens).toBe(4096)

    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'gpt-4.1',
      'openai',
      expect.objectContaining({ contextLength: 32_768, maxTokens: 4096 })
    )
  })

  it.each([
    { contextLength: 32_768, maxTokens: 16_384, next: '8192', expected: [8192, 4096] },
    { contextLength: 8192, maxTokens: 4096, next: '48000', expected: [48_000, 24_000] }
  ])(
    'keeps a derived $contextLength / $maxTokens config in sync when reopened',
    async ({ contextLength, maxTokens, next, expected }) => {
      const { wrapper, modelConfigStore } = await setup({
        providerId: 'ollama',
        modelId: 'unknown-local-model',
        modelName: 'Unknown local model',
        modelConfig: { contextLength, maxTokens, derivedMaxTokens: true, isUserDefined: true },
        useRealInput: true
      })
      const vm = wrapper.vm as any

      await typeContextLength(wrapper, next, { mode: 'paste' })
      expect(vm.config.contextLength).toBe(expected[0])
      expect(vm.config.maxTokens).toBe(expected[1])

      await vm.handleSave()
      expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
        'unknown-local-model',
        'ollama',
        expect.objectContaining({
          contextLength: expected[0],
          maxTokens: expected[1],
          derivedMaxTokens: true
        })
      )
    }
  )

  it('keeps a catalog 16384 output when the window is pasted to 24576', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'new-api',
      providerApiType: 'new-api',
      modelId: 'gpt-4o-mini',
      modelName: 'GPT-4o mini',
      modelConfig: { contextLength: 128_000, maxTokens: 16_384 },
      useRealInput: true
    })
    const vm = wrapper.vm as any

    await typeContextLength(wrapper, '24576', { mode: 'paste' })
    expect(vm.config.contextLength).toBe(24_576)
    expect(vm.config.maxTokens).toBe(16_384)

    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'gpt-4o-mini',
      'new-api',
      expect.objectContaining({ contextLength: 24_576, maxTokens: 16_384 })
    )
  })

  it('does not treat an unmarked complete config as derived', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'openai',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1',
      modelConfig: { contextLength: 16_000, maxTokens: 4096, isUserDefined: false },
      useRealInput: true
    })
    const vm = wrapper.vm as any

    await typeContextLength(wrapper, '48000', { mode: 'paste' })
    expect(vm.config.maxTokens).toBe(4096)

    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'gpt-4.1',
      'openai',
      expect.objectContaining({ contextLength: 48_000, maxTokens: 4096 })
    )
  })

  it('keeps an unmarked 32000 output when the window grows to 48000', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'openai',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1',
      modelConfig: { contextLength: 128_000, maxTokens: 32_000, isUserDefined: true },
      useRealInput: true
    })
    const vm = wrapper.vm as any

    await typeContextLength(wrapper, '48000', { mode: 'paste' })
    expect(vm.config.maxTokens).toBe(32_000)

    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'gpt-4.1',
      'openai',
      expect.objectContaining({ contextLength: 48_000, maxTokens: 32_000 })
    )
  })
})

describe('ModelConfigDialog confirmation labels', () => {
  it('passes translated labels to confirmation dialogs', async () => {
    const { wrapper } = await setup({
      providerId: 'openai',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1'
    })

    const dialogs = wrapper.findAll('[data-testid="confirm-dialog"]')
    expect(dialogs[0].attributes('data-confirm-label')).toBe(
      'settings.model.modelConfig.resetConfirm.confirm'
    )
    expect(dialogs[0].attributes('data-cancel-label')).toBe('settings.model.modelConfig.cancel')
    expect(dialogs[1].attributes('data-confirm-label')).toBe('dialog.mutualExclusive.confirmEnable')
    expect(dialogs[1].attributes('data-cancel-label')).toBe('dialog.cancel')
  })
})

describe('ModelConfigDialog custom model persistence', () => {
  it('blocks duplicate saves and keeps the dialog open with localized feedback on failure', async () => {
    const deferred = createDeferred<void>()
    const { wrapper, modelStore } = await setup({
      providerId: 'openai',
      modelId: '',
      modelName: '',
      mode: 'create'
    })
    modelStore.saveCustomModel.mockReturnValue(deferred.promise)
    ;(wrapper.vm as any).modelIdField = 'custom-model'
    ;(wrapper.vm as any).modelNameField = 'Custom Model'
    ;(wrapper.vm as any).queueCapabilityRefresh()
    await flushPromises()

    const firstSave = (wrapper.vm as any).handleSave()
    const duplicateSave = (wrapper.vm as any).handleSave()
    expect(modelStore.saveCustomModel).toHaveBeenCalledTimes(1)

    deferred.reject(new Error('injected failure'))
    await Promise.all([firstSave, duplicateSave])
    await nextTick()

    expect(wrapper.text()).toContain('settings.deepchatAgents.saveFeedback.saveFailed')
    expect(wrapper.get('[role="alert"]').text()).toBe(
      'settings.deepchatAgents.saveFeedback.saveFailed'
    )
    expect(wrapper.emitted('update:open')).toBeUndefined()
  })
})

describe('ModelConfigDialog reasoning portraits', () => {
  it('stops refreshing a closed mounted dialog and ignores late configuration loads', async () => {
    const { wrapper, modelClient, modelConfigStore } = await setup({
      providerId: 'openai',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1'
    })
    const listener = modelClient.onModelsChanged.mock.calls[0][0] as any
    expect(modelClient.getCapabilities).toHaveBeenCalledTimes(1)
    await wrapper.setProps({ open: false })
    listener({ reason: 'provider-db-updated' })
    await flushPromises()
    expect(modelClient.getCapabilities).toHaveBeenCalledTimes(1)

    const pending = createDeferred<Record<string, unknown>>()
    modelConfigStore.getModelConfigFresh.mockReturnValueOnce(pending.promise)
    await wrapper.setProps({ open: true })
    await wrapper.setProps({ open: false })
    pending.resolve({ reasoning: true })
    await flushPromises()
    listener({ reason: 'provider-db-updated' })
    await flushPromises()
    expect(modelClient.getCapabilities).toHaveBeenCalledTimes(1)

    await wrapper.setProps({ open: true })
    await flushPromises()
    expect(modelClient.getCapabilities).toHaveBeenCalledTimes(2)
    wrapper.unmount()
  })

  it.each(['low', undefined] as const)(
    'reconciles exclusive controls after a catalog refresh with effort %s',
    async (reasoningEffort) => {
      const options: SetupOptions = {
        providerId: 'dashscope',
        modelId: 'qwen3.8-max',
        modelName: 'Qwen3.8 Max',
        modelConfig: { reasoningEffort, thinkingBudget: 8192 },
        reasoningPortrait: {
          supported: true,
          mode: 'effort',
          effortOptions: ['none', 'low', 'medium', 'xhigh'],
          budget: { min: 0, max: 262144 }
        }
      }
      const { wrapper, modelClient, modelConfigStore } = await setup(options)
      const vm = wrapper.vm as any
      expect(vm.config.thinkingBudget).toBe(8192)
      modelClient.getCapabilities.mockResolvedValue(
        createCapabilityResult({
          ...options,
          reasoningPortrait: { ...options.reasoningPortrait, budgetExclusiveWithEffort: true }
        })
      )
      const listener = modelClient.onModelsChanged.mock.calls[0][0] as any
      listener({ reason: 'provider-db-updated' })
      await flushPromises()

      const expectedBudget = reasoningEffort === undefined ? 8192 : undefined
      expect(vm.effectiveReasoningEffort).toBe(reasoningEffort ?? '__budget')
      expect(
        wrapper
          .find('[placeholder="settings.model.modelConfig.thinkingBudget.placeholder"]')
          .exists()
      ).toBe(reasoningEffort === undefined)
      await vm.handleSave()
      expect(modelConfigStore.setModelConfig).toHaveBeenCalledOnce()
      expect(modelConfigStore.setModelConfig.mock.calls[0][2]).toMatchObject({
        reasoningEffort,
        thinkingBudget: expectedBudget
      })
      wrapper.unmount()
    }
  )

  it('offers default, effort and an explicit alternative budget without inventing defaults', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'dashscope',
      modelId: 'qwen3.8-max',
      modelName: 'Qwen3.8 Max',
      modelConfig: { reasoningEffort: undefined, thinkingBudget: undefined },
      reasoningPortrait: {
        supported: true,
        mode: 'effort',
        effort: 'xhigh',
        effortOptions: ['none', 'low', 'medium', 'xhigh'],
        budgetExclusiveWithEffort: true,
        budget: { min: 0, max: 262144 }
      }
    })
    const vm = wrapper.vm as any
    expect(vm.effectiveReasoningEffort).toBe('__default')
    expect(vm.config.thinkingBudget).toBeUndefined()
    expect(vm.genericThinkingBudgetError).toBe('')
    expect(wrapper.find('[value="__default"]').exists()).toBe(true)
    const toggle = wrapper.findComponent('[data-setting-control="thinkingBudget-toggle"]')
    toggle.vm.$emit('update:modelValue', true)
    await flushPromises()
    vm.effectiveThinkingBudget = 8192
    expect(vm.effectiveReasoningEffort).toBe('__budget')
    expect(vm.config.reasoningEffort).toBeUndefined()
    vm.effectiveReasoningEffort = 'low'
    expect(vm.config.thinkingBudget).toBeUndefined()
    vm.effectiveReasoningEffort = '__default'
    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).toHaveBeenCalled()
    const saved = modelConfigStore.setModelConfig.mock.calls.at(-1)![2]
    expect(saved.reasoningEffort).toBeUndefined()
    expect(saved.thinkingBudget).toBeUndefined()
    wrapper.unmount()
  })

  it.each(['', 0.5])('rejects invalid explicit budgets (%s) before saving', async (value) => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'dashscope',
      modelId: 'qwen3.8-max',
      modelName: 'Qwen3.8 Max',
      modelConfig: { reasoningEffort: undefined, thinkingBudget: 8192 },
      reasoningPortrait: {
        supported: true,
        mode: 'effort',
        effortOptions: ['none', 'low', 'medium', 'xhigh'],
        budgetExclusiveWithEffort: true,
        budget: { min: 0, max: 262144 }
      }
    })
    const input = wrapper.findComponent(
      '[placeholder="settings.model.modelConfig.thinkingBudget.placeholder"]'
    )
    input.vm.$emit('update:modelValue', value)
    await nextTick()
    await (wrapper.vm as any).handleSave()
    expect(modelConfigStore.setModelConfig).not.toHaveBeenCalled()
    expect(wrapper.text()).toContain(
      value === ''
        ? 'chat.advancedSettings.validation.finiteNumber'
        : 'chat.advancedSettings.validation.nonNegativeInteger'
    )

    for (const validValue of [0, 262144]) {
      input.vm.$emit('update:modelValue', validValue)
      await nextTick()
      await (wrapper.vm as any).handleSave()
      expect(modelConfigStore.setModelConfig.mock.calls.at(-1)![2].thinkingBudget).toBe(validValue)
    }
    wrapper.unmount()
  })

  it('uses the resolved New API route for GPT-5.6 defaults until the route is edited', async () => {
    const { wrapper, modelClient } = await setup({
      providerId: 'new-api',
      modelId: 'gpt-5.6-sol',
      modelName: 'GPT-5.6 Sol',
      providerApiType: 'new-api',
      providerModels: [
        {
          id: 'gpt-5.6-sol',
          name: 'GPT-5.6 Sol',
          type: ModelType.Chat,
          endpointType: 'openai',
          supportedEndpointTypes: ['openai', 'openai-response'],
          ownedBy: 'openai'
        }
      ],
      modelConfig: {
        endpointType: 'openai',
        reasoning: true,
        reasoningEffort: 'medium',
        verbosity: 'medium'
      },
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true,
        mode: 'effort',
        effort: 'medium',
        effortOptions: ['none', 'low', 'medium', 'high', 'xhigh', 'max'],
        verbosity: 'medium',
        verbosityOptions: ['low', 'medium', 'high']
      }
    })

    expect(modelClient.getCapabilities).toHaveBeenCalledTimes(1)
    expect(modelClient.getCapabilities).toHaveBeenCalledWith({
      providerId: 'new-api',
      modelId: 'gpt-5.6-sol',
      reasoningEnabled: true
    })
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.none')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.max')
    expect(wrapper.text()).toContain('settings.model.modelConfig.verbosity.label')

    ;(wrapper.vm as any).config.endpointType = 'openai-response'
    await vi.waitFor(() => expect(modelClient.getCapabilities).toHaveBeenCalledTimes(2))

    expect(modelClient.getCapabilities).toHaveBeenLastCalledWith({
      providerId: 'new-api',
      modelId: 'gpt-5.6-sol',
      routeOverride: {
        apiEndpoint: ApiEndpointType.Chat,
        endpointType: 'openai-response',
        type: ModelType.Chat
      },
      reasoningEnabled: true
    })
  })

  it('treats new-api anthropic routes as editable anthropic toggles with conditional subsettings', async () => {
    const { wrapper } = await setup({
      providerId: 'new-api',
      modelId: 'claude-opus-4-7',
      modelName: 'Claude Opus 4.7',
      providerApiType: 'new-api',
      capabilityProviderId: 'anthropic',
      providerModels: [
        {
          id: 'claude-opus-4-7',
          name: 'Claude Opus 4.7',
          supportedEndpointTypes: ['anthropic'],
          endpointType: 'anthropic'
        }
      ],
      modelConfig: {
        endpointType: 'anthropic',
        reasoning: false,
        reasoningEffort: 'high',
        reasoningVisibility: undefined
      },
      reasoningPortrait: {
        supported: true,
        defaultEnabled: false,
        mode: 'effort',
        effort: 'high',
        effortOptions: ['low', 'medium', 'high', 'xhigh', 'max'],
        visibility: 'omitted'
      }
    })

    expect((wrapper.vm as any).reasoningToggleMode).toBe('toggle')
    expect((wrapper.vm as any).reasoningToggleDisabled).toBe(false)
    expect((wrapper.vm as any).showReasoningEffort).toBe(false)
    expect((wrapper.vm as any).showReasoningVisibility).toBe(false)

    ;(wrapper.vm as any).config.reasoning = true
    await nextTick()
    await flushPromises()

    expect((wrapper.vm as any).showReasoningEffort).toBe(true)
    expect((wrapper.vm as any).showReasoningVisibility).toBe(true)
    expect((wrapper.vm as any).config.reasoningVisibility).toBe('omitted')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.max')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningVisibility.label')
    expect(wrapper.text()).toContain(
      'settings.model.modelConfig.reasoningVisibility.options.summarized'
    )
  })

  it('shows level choices and defaults while hiding budget controls', async () => {
    const { wrapper } = await setup({
      providerId: 'vertex',
      modelId: 'gemini-3-flash-preview',
      modelName: 'Gemini 3 Flash Preview',
      modelConfig: {
        reasoning: true,
        reasoningEffort: undefined,
        thinkingBudget: undefined
      },
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true,
        mode: 'level',
        level: 'high',
        levelOptions: ['minimal', 'low', 'medium', 'high']
      }
    })

    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.label')
    expect((wrapper.vm as any).effectiveReasoningEffort).toBe('high')
    for (const level of ['minimal', 'low', 'medium', 'high']) {
      expect(wrapper.text()).toContain(
        `settings.model.modelConfig.reasoningEffort.options.${level}`
      )
    }
    ;(wrapper.vm as any).effectiveReasoningEffort = 'low'
    await nextTick()
    expect((wrapper.vm as any).config.reasoningEffort).toBe('low')
    expect(wrapper.text()).not.toContain('settings.model.modelConfig.thinkingBudget.label')
  })

  it('renders fixed temperature policy without rewriting stored intent', async () => {
    const { wrapper } = await setup({
      providerId: 'moonshot',
      modelId: 'moonshotai/kimi-k2.6:thinking',
      modelName: 'Kimi K2.6 Thinking',
      modelConfig: {
        reasoning: false,
        temperature: 0.6
      },
      requestPolicy: {
        temperature: { mode: 'fixed', value: 1 },
        topP: { mode: 'passthrough' },
        reasoning: { mode: 'fixed', value: true }
      },
      reasoningPortrait: {
        supported: true,
        defaultEnabled: false,
        mode: 'budget',
        budget: { min: 0, max: 32768, default: 8192 }
      }
    })

    expect((wrapper.vm as any).temperatureControl).toEqual({ mode: 'fixed', value: 1 })
    expect((wrapper.vm as any).temperaturePolicyHint).toBe(
      'settings.model.temperatureFixedByPolicy'
    )
    expect((wrapper.vm as any).temperatureInputValue).toBe(1)
    expect((wrapper.vm as any).config.temperature).toBe(0.6)
    expect((wrapper.vm as any).config.reasoning).toBe(false)
    expect((wrapper.vm as any).reasoningToggleMode).toBe('indicator')
    expect((wrapper.vm as any).reasoningToggleValue).toBe(true)
  })

  it('locks generic fixed top-p policy without overwriting stored intent', async () => {
    const { wrapper } = await setup({
      providerId: 'proxy',
      modelId: 'fixed-sampling-model',
      modelName: 'Fixed Sampling Model',
      modelConfig: {
        topP: 0.4
      },
      requestPolicy: {
        temperature: { mode: 'passthrough' },
        topP: { mode: 'fixed', value: 0.8 },
        reasoning: { mode: 'passthrough' }
      }
    })

    expect((wrapper.vm as any).topPControl).toEqual({ mode: 'fixed', value: 0.8 })
    expect((wrapper.vm as any).topPInputValue).toBe('0.8')
    expect((wrapper.vm as any).config.topP).toBe(0.4)
    expect((wrapper.vm as any).topPPolicyHint).toBe('settings.model.topPFixedByPolicy')
    expect(wrapper.find('#topP').attributes('disabled')).toBeDefined()
  })

  it('keeps model defaults editable when capability resolution fails', async () => {
    const options: SetupOptions = {
      providerId: 'aihubmix',
      modelId: 'kimi-k3',
      modelName: 'Kimi K3',
      isCustomModel: true,
      customModels: [{ id: 'kimi-k3', name: 'Kimi K3' }],
      modelConfig: {
        temperature: 0.6,
        topP: 0.4
      },
      requestPolicy: {
        temperature: { mode: 'omit' },
        topP: { mode: 'omit' },
        reasoning: { mode: 'fixed', value: true }
      },
      getCapabilities: () => Promise.reject(new Error('ipc unavailable'))
    }
    const { wrapper, modelStore } = await setup(options)

    expect((wrapper.vm as any).temperatureControl).toEqual({ mode: 'hidden' })
    expect((wrapper.vm as any).topPControl).toEqual({ mode: 'hidden' })
    expect((wrapper.vm as any).capabilityResolutionSettledForCurrentModel).toBe(true)
    expect((wrapper.vm as any).isValid).toBe(true)
    expect((wrapper.vm as any).temperatureSettingReadOnly).toBe(false)
    expect((wrapper.vm as any).topPSettingReadOnly).toBe(false)
    expect(wrapper.text()).toContain('settings.model.modelConfig.temperature.label')
    expect(wrapper.text()).toContain('settings.model.modelConfig.topP.label')

    ;(wrapper.vm as any).temperatureInputValue = 0.9
    ;(wrapper.vm as any).topPInputValue = '0.6'
    await (wrapper.vm as any).handleSave()

    expect(modelStore.saveCustomModel).toHaveBeenCalledWith(
      'aihubmix',
      'kimi-k3',
      expect.objectContaining({ id: 'kimi-k3' }),
      expect.objectContaining({
        temperature: 0.9,
        topP: 0.6
      })
    )

    ;(wrapper.vm as any).modelIdField = 'other-model'
    await nextTick()
    expect((wrapper.vm as any).capabilityResolutionSettledForCurrentModel).toBe(false)
    expect((wrapper.vm as any).isValid).toBe(false)
  })
})

describe('ModelConfigDialog OpenAI image generation settings', () => {
  it('hides media controls while a draft endpoint capability query is pending or fails', async () => {
    const pending = createDeferred<Record<string, unknown>>()
    const options: SetupOptions = {
      providerId: 'custom',
      providerApiType: 'openai-compatible',
      modelId: 'custom-media',
      modelName: 'Custom Media',
      modelConfig: { imageGeneration: { size: '1024x1024' }, videoGeneration: { duration: 8 } },
      mediaSettings: { image: true, video: false }
    }
    let requests = 0
    const { wrapper, modelClient, modelConfigStore } = await setup({
      ...options,
      getCapabilities: () =>
        ++requests === 1 ? Promise.resolve(createCapabilityResult(options)) : pending.promise
    })
    expect(wrapper.text()).toContain('settings.model.modelConfig.imageGeneration.size.label')
    ;(wrapper.vm as any).config.apiEndpoint = ApiEndpointType.Video
    await nextTick()
    expect(wrapper.text()).not.toContain('settings.model.modelConfig.imageGeneration.size.label')
    await vi.waitFor(() => expect(modelClient.getCapabilities).toHaveBeenCalledTimes(2))
    expect(modelClient.getCapabilities).toHaveBeenLastCalledWith(
      expect.objectContaining({
        routeOverride: expect.objectContaining({ apiEndpoint: ApiEndpointType.Video })
      })
    )
    pending.reject(new Error('capability unavailable'))
    await flushPromises()
    expect((wrapper.vm as any).showOpenAIImageGenerationSettings).toBe(false)
    expect((wrapper.vm as any).showOpenAIVideoGenerationSettings).toBe(false)
    await (wrapper.vm as any).handleSave()
    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'custom-media',
      'custom',
      expect.objectContaining({
        imageGeneration: { size: '1024x1024' },
        videoGeneration: { duration: 8 }
      })
    )
  })

  it.each([{ providerId: 'openai', providerApiType: 'openai' }])(
    'uses the image settings form for gpt-image-2 on $providerId',
    async (provider) => {
      const { wrapper } = await setup({
        mediaSettings: { image: true, video: false },
        providerId: provider.providerId,
        modelId: 'gpt-image-2',
        modelName: 'GPT Image 2',
        providerApiType: provider.providerApiType,
        modelConfig: {
          imageGeneration: {
            size: '1024x1024'
          }
        }
      })

      expect((wrapper.vm as any).showOpenAIImageGenerationSettings).toBe(true)
      expect(wrapper.text()).toContain('settings.model.modelConfig.imageGeneration.size.label')
      expect(wrapper.text()).toContain('settings.model.modelConfig.timeout.label')
      expect(wrapper.text()).not.toContain('settings.model.modelConfig.contextLength.label')
      expect(wrapper.text()).not.toContain('settings.model.modelConfig.maxTokens.label')
      expect(wrapper.text()).not.toContain('settings.model.modelConfig.interleavedThinking.label')
    }
  )

  it.each([{ providerId: 'openai', providerApiType: 'openai' }])(
    'saves normalized image settings for gpt-image-2 on $providerId',
    async (provider) => {
      const { wrapper, modelConfigStore } = await setup({
        mediaSettings: { image: true, video: false },
        providerId: provider.providerId,
        modelId: 'gpt-image-2',
        modelName: 'GPT Image 2',
        providerApiType: provider.providerApiType,
        modelConfig: {
          topP: 0.4
        }
      })

      ;(wrapper.vm as any).config.imageGeneration = {
        size: '1792x1024',
        quality: 'high',
        outputFormat: 'jpeg',
        outputCompression: 80,
        background: 'opaque',
        moderation: 'low'
      }
      await (wrapper.vm as any).handleSave()

      expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
        'gpt-image-2',
        provider.providerId,
        expect.objectContaining({
          topP: 0.4,
          imageGeneration: {
            size: '1792x1024',
            quality: 'high',
            outputFormat: 'jpeg',
            outputCompression: 80,
            background: 'opaque',
            moderation: 'low'
          }
        })
      )
    }
  )
})

describe('ModelConfigDialog new-api endpoint normalization', () => {
  it('restores chat routing when switching type away from image-generation', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'new-api',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1',
      providerApiType: 'new-api',
      providerModels: [
        {
          id: 'gpt-4.1',
          name: 'GPT-4.1',
          type: ModelType.Chat,
          supportedEndpointTypes: ['openai', 'image-generation'],
          endpointType: 'openai'
        }
      ],
      modelConfig: {
        type: ModelType.ImageGeneration,
        apiEndpoint: ApiEndpointType.Image,
        endpointType: 'image-generation',
        isUserDefined: true
      }
    })

    expect((wrapper.vm as any).config.apiEndpoint).toBe(ApiEndpointType.Image)
    expect((wrapper.vm as any).config.type).toBe(ModelType.ImageGeneration)

    ;(wrapper.vm as any).config.type = ModelType.Chat
    await nextTick()
    await flushPromises()

    expect((wrapper.vm as any).availableEndpointTypes).toEqual([
      'openai',
      'openai-response',
      'anthropic',
      'gemini'
    ])
    expect((wrapper.vm as any).config.endpointType).toBe('openai')
    expect((wrapper.vm as any).config.apiEndpoint).toBe(ApiEndpointType.Chat)
    expect((wrapper.vm as any).config.type).toBe(ModelType.Chat)

    await (wrapper.vm as any).handleSave()

    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'gpt-4.1',
      'new-api',
      expect.objectContaining({
        endpointType: 'openai',
        apiEndpoint: ApiEndpointType.Chat,
        type: ModelType.Chat
      })
    )
  })

  it('filters endpoint choices from model type for custom models', async () => {
    const { wrapper, modelStore } = await setup({
      providerId: 'new-api',
      modelId: '',
      modelName: '',
      providerApiType: 'new-api',
      mode: 'create',
      modelConfig: {
        type: ModelType.Chat,
        apiEndpoint: ApiEndpointType.Chat
      }
    })

    expect((wrapper.vm as any).availableEndpointTypes).toEqual([
      'openai',
      'openai-response',
      'anthropic',
      'gemini'
    ])

    ;(wrapper.vm as any).config.endpointType = 'image-generation'
    await nextTick()
    await flushPromises()

    expect((wrapper.vm as any).config.endpointType).toBe('openai')
    expect((wrapper.vm as any).config.apiEndpoint).toBe(ApiEndpointType.Chat)
    expect((wrapper.vm as any).config.type).toBe(ModelType.Chat)

    ;(wrapper.vm as any).config.type = ModelType.ImageGeneration
    await nextTick()
    await flushPromises()

    expect((wrapper.vm as any).availableEndpointTypes).toEqual(['image-generation'])
    expect((wrapper.vm as any).config.endpointType).toBe('image-generation')
    expect((wrapper.vm as any).config.apiEndpoint).toBe(ApiEndpointType.Image)
    expect((wrapper.vm as any).config.type).toBe(ModelType.ImageGeneration)

    ;(wrapper.vm as any).config.type = ModelType.Chat
    await nextTick()
    await flushPromises()

    expect((wrapper.vm as any).availableEndpointTypes).toEqual([
      'openai',
      'openai-response',
      'anthropic',
      'gemini'
    ])
    expect((wrapper.vm as any).config.endpointType).toBe('openai')
    expect((wrapper.vm as any).config.apiEndpoint).toBe(ApiEndpointType.Chat)
    expect((wrapper.vm as any).config.type).toBe(ModelType.Chat)

    ;(wrapper.vm as any).modelIdField = 'custom-image-model'
    ;(wrapper.vm as any).modelNameField = 'Custom Image Model'
    ;(wrapper.vm as any).queueCapabilityRefresh()
    await flushPromises()
    await (wrapper.vm as any).handleSave()

    expect(modelStore.saveCustomModel).toHaveBeenCalledWith(
      'new-api',
      undefined,
      expect.objectContaining({ id: 'custom-image-model' }),
      expect.objectContaining({
        endpointType: 'openai',
        apiEndpoint: ApiEndpointType.Chat,
        type: ModelType.Chat
      })
    )
  })

  it('refreshes capability policy after a create-mode model ID is entered', async () => {
    const capabilityRequest = createDeferred<Record<string, unknown>>()
    const options: SetupOptions = {
      providerId: 'new-api',
      modelId: '',
      modelName: '',
      providerApiType: 'new-api',
      mode: 'create',
      getCapabilities: () => capabilityRequest.promise
    }
    const { wrapper, modelClient } = await setup(options)

    ;(wrapper.vm as any).modelIdField = 'kimi-k3'
    await vi.waitFor(() =>
      expect(modelClient.getCapabilities).toHaveBeenCalledWith(
        expect.objectContaining({
          providerId: 'new-api',
          modelId: 'kimi-k3',
          reasoningEnabled: expect.any(Boolean)
        })
      )
    )
    expect(modelClient.getCapabilities).toHaveBeenCalledTimes(1)

    ;(wrapper.vm as any).queueCapabilityRefreshForIdentityChange()
    await nextTick()
    expect(modelClient.getCapabilities).toHaveBeenCalledTimes(1)

    capabilityRequest.resolve(createCapabilityResult(options, 'kimi-k3'))
    await flushPromises()

    ;(wrapper.vm as any).queueCapabilityRefreshForIdentityChange()
    await nextTick()
    await flushPromises()
    expect(modelClient.getCapabilities).toHaveBeenCalledTimes(1)
  })

  it('keeps loading guard active until the latest overlapping load finishes', async () => {
    const firstLoad = createDeferred<Record<string, unknown>>()
    const secondLoad = createDeferred<Record<string, unknown>>()
    const getModelConfig = vi
      .fn()
      .mockReturnValueOnce(firstLoad.promise)
      .mockReturnValueOnce(secondLoad.promise)

    const { wrapper, modelConfigStore } = await setup({
      providerId: 'new-api',
      modelId: 'gpt-4.1',
      modelName: 'GPT-4.1',
      providerApiType: 'new-api',
      providerModels: [
        {
          id: 'gpt-4.1',
          name: 'GPT-4.1',
          type: ModelType.Chat,
          supportedEndpointTypes: ['openai'],
          selectableEndpointTypes: ['openai', 'openai-response', 'anthropic', 'gemini'],
          endpointType: 'openai'
        }
      ],
      getModelConfig
    })

    void (wrapper.vm as any).loadConfig()
    await nextTick()

    expect(modelConfigStore.getModelConfigFresh).toHaveBeenCalledTimes(2)
    expect((wrapper.vm as any).isLoadingModelConfig).toBe(true)

    firstLoad.resolve({
      type: ModelType.ImageGeneration,
      endpointType: 'image-generation',
      isUserDefined: true
    })
    await flushPromises()
    await nextTick()

    expect((wrapper.vm as any).isLoadingModelConfig).toBe(true)
    expect((wrapper.vm as any).hasManualModelTypeSelection).toBe(false)
    expect((wrapper.vm as any).config.type).toBe(ModelType.Chat)

    secondLoad.resolve({
      type: ModelType.Chat,
      endpointType: 'openai',
      isUserDefined: true
    })
    await flushPromises()
    await nextTick()

    expect((wrapper.vm as any).isLoadingModelConfig).toBe(false)
    expect((wrapper.vm as any).hasManualModelTypeSelection).toBe(false)
    expect((wrapper.vm as any).config.type).toBe(ModelType.Chat)
    expect((wrapper.vm as any).config.endpointType).toBe('openai')
  })

  it('revalidates endpoint selection when provider metadata changes available endpoints', async () => {
    const { wrapper, modelStore } = await setup({
      providerId: 'new-api',
      modelId: 'media-debug-model',
      modelName: 'Media Debug Model',
      providerApiType: 'new-api',
      providerModels: [
        {
          id: 'media-debug-model',
          name: 'Media Debug Model',
          type: ModelType.ImageGeneration,
          supportedEndpointTypes: ['openai', 'image-generation'],
          selectableEndpointTypes: ['image-generation'],
          endpointType: 'image-generation'
        }
      ],
      modelConfig: {
        type: undefined,
        endpointType: 'image-generation',
        isUserDefined: false
      }
    })

    expect((wrapper.vm as any).availableEndpointTypes).toEqual(['image-generation'])
    expect((wrapper.vm as any).config.endpointType).toBe('image-generation')

    Object.assign(modelStore.allProviderModels[0].models[0], {
      type: ModelType.Chat,
      supportedEndpointTypes: ['openai'],
      selectableEndpointTypes: ['openai', 'openai-response', 'anthropic', 'gemini'],
      endpointType: 'openai'
    })
    await nextTick()
    await flushPromises()

    expect((wrapper.vm as any).availableEndpointTypes).toEqual([
      'openai',
      'openai-response',
      'anthropic',
      'gemini'
    ])
    expect((wrapper.vm as any).config.endpointType).toBe('openai')
    expect((wrapper.vm as any).config.apiEndpoint).toBe(ApiEndpointType.Chat)
    expect((wrapper.vm as any).config.type).toBe(ModelType.Chat)
  })
})

describe('ModelConfigDialog source limit conflicts', () => {
  it('creates a catalog-matched custom model with a source conflict', async () => {
    const { wrapper, modelStore } = await setup({
      providerId: 'openrouter',
      providerApiType: 'openai-compatible',
      modelId: '',
      modelName: '',
      mode: 'create',
      useRealInput: true,
      getModelConfig: () => ({
        contextLength: 8192,
        maxTokens: 32_000,
        derivedMaxTokens: false
      })
    })
    const vm = wrapper.vm as any
    vm.modelIdField = 'typesafe/jev-router'
    vm.modelNameField = 'TypeSafe: Jev Router'
    await vi.waitFor(() => expect(vm.limitResolutionStatus).toBe('ready'))

    expect(vm.config).toMatchObject({ contextLength: 8192, maxTokens: 32_000 })
    expect(wrapper.text()).not.toContain(
      'chat.advancedSettings.validation.maxTokensWithinContextLength'
    )

    await vm.handleSave()
    expect(modelStore.saveCustomModel).toHaveBeenCalledWith(
      'openrouter',
      undefined,
      expect.objectContaining({
        id: 'typesafe/jev-router',
        contextLength: 8192,
        maxTokens: 32_000
      }),
      expect.objectContaining({ contextLength: 8192, maxTokens: 32_000 })
    )
  })

  it('saves a source-conflict model when only timeout changes', async () => {
    const { wrapper, modelConfigStore } = await setup({
      providerId: 'poe',
      providerApiType: 'openai-compatible',
      modelId: 'trytako/tako',
      modelName: 'Tako',
      modelConfig: {
        contextLength: 2048,
        maxTokens: 8192,
        timeout: 600_000,
        derivedMaxTokens: false,
        isUserDefined: false
      },
      useRealInput: true
    })
    const vm = wrapper.vm as any
    await vi.waitFor(() => expect(vm.limitResolutionStatus).toBe('ready'))

    await wrapper.find('#timeout').setValue('120000')
    expect(wrapper.text()).not.toContain(
      'chat.advancedSettings.validation.maxTokensWithinContextLength'
    )

    await vm.handleSave()
    expect(modelConfigStore.setModelConfig).toHaveBeenCalledWith(
      'trytako/tako',
      'poe',
      expect.objectContaining({
        contextLength: 2048,
        maxTokens: 8192,
        timeout: 120_000
      })
    )
  })

  it('still blocks a user-entered conflict and keeps the original output', async () => {
    const { wrapper, modelStore } = await setup({
      providerId: 'openrouter',
      providerApiType: 'openai-compatible',
      modelId: '',
      modelName: '',
      mode: 'create',
      useRealInput: true,
      getModelConfig: () => ({
        contextLength: 8192,
        maxTokens: 32_000,
        derivedMaxTokens: false
      })
    })
    const vm = wrapper.vm as any
    vm.modelIdField = 'typesafe/jev-router'
    vm.modelNameField = 'TypeSafe: Jev Router'
    await vi.waitFor(() => expect(vm.limitResolutionStatus).toBe('ready'))

    await typeContextLength(wrapper, '4096', { mode: 'digits' })
    expect(vm.config.contextLength).toBe(4096)
    expect(vm.config.maxTokens).toBe(32_000)
    expect(wrapper.text()).toContain(
      'chat.advancedSettings.validation.maxTokensWithinContextLength'
    )

    await vm.handleSave()
    expect(modelStore.saveCustomModel).not.toHaveBeenCalled()
  })
})
