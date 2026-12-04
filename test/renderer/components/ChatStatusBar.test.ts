vi.mock('@/stores/acpExtensions', () => ({
  useAcpExtensionsStore: () => ({
    requests: [],
    states: {},
    inspect: vi.fn(),
    dockedConversationId: null
  })
}))
import { describe, expect, it, vi } from 'vitest'
import { defineComponent, h, reactive, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import type { ReasoningEffort, ReasoningPortrait } from '../../../src/shared/types/model-db'
import type { AcpConfigState } from '@shared/types/acp'
import type { ImageGenerationOptions } from '../../../src/shared/imageGenerationSettings'
import type {
  PermissionMode,
  SessionContextOccupancySnapshot
} from '../../../src/shared/types/agent-interface'
import type { ModelRequestPolicy } from '../../../src/shared/modelRequestPolicy'
import type {
  OrchestrationPolicy,
  OrchestrationCapability
} from '../../../src/shared/orchestration/policy'

const TEST_TIMEOUT_MS = 20000

type TestGenerationSettings = {
  systemPrompt: string
  temperature: number
  topP?: number
  contextLength: number
  maxTokens: number
  apiEndpoint?: 'chat' | 'image'
  endpointType?: string
  type?: 'chat' | 'embedding' | 'rerank' | 'imageGeneration'
  reasoning?: boolean
  thinkingBudget?: number
  reasoningEffort?: ReasoningEffort
  reasoningVisibility?: 'omitted' | 'summarized'
  verbosity?: 'low' | 'medium' | 'high'
  imageGeneration?: ImageGenerationOptions
}

type ExtraModelGroup = {
  providerId: string
  providerName: string
  apiType?: string
  models: Array<{
    id: string
    name: string
    type?: 'chat' | 'embedding' | 'rerank' | 'imageGeneration'
    endpointType?: string
    supportedEndpointTypes?: string[]
  }>
}

type SetupOptions = {
  showAgentBadge?: boolean
  agentId?: string
  agentType?: 'deepchat' | 'acp'
  hasActiveSession?: boolean
  activeProviderId?: string
  activeModelId?: string
  activeProjectDir?: string | null
  activePermissionMode?: PermissionMode
  supportsEffort?: boolean
  setSessionModelError?: Error
  defaultModel?: { providerId: string; modelId: string } | null
  preferredModel?: { providerId: string; modelId: string } | null
  extraModelGroups?: ExtraModelGroup[]
  reasoningEffortDefault?: ReasoningEffort
  modelConfig?: Partial<TestGenerationSettings>
  sessionSettings?: Partial<TestGenerationSettings> | null
  draftGenerationSettings?: Partial<TestGenerationSettings>
  reasoningPortrait?: ReasoningPortrait | null
  capabilityProviderId?: string
  mediaSettings?: { image: boolean; video: boolean }
  temperatureCapability?: boolean | undefined
  requestPolicy?: ModelRequestPolicy
  capabilityRequestError?: Error
  projectPath?: string | null
  acpDraftSessionId?: string | null
  acpProcessConfig?: AcpConfigState | null
  acpSessionConfig?: AcpConfigState | null
  deferStartupTasks?: boolean
  modelStoreInitialized?: boolean
  modelStoreInitializationError?: Error | null
  initializeModels?: () => Promise<void>
  activeOrchestrationPolicy?: OrchestrationPolicy
  draftOrchestrationPolicy?: OrchestrationPolicy
  orchestrationCapability?: OrchestrationCapability
  orchestrationCapabilityError?: Error
  setOrchestrationPolicyError?: Error
  contextOccupancy?: SessionContextOccupancySnapshot | null
}

const createDeferred = <T>() => {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const clickablePassthrough = (name: string) =>
  defineComponent({
    name,
    emits: ['select'],
    template: '<div @click="$emit(\'select\', $event)"><slot /></div>'
  })

const ButtonStub = defineComponent({
  name: 'Button',
  props: {
    disabled: { type: Boolean, default: false }
  },
  emits: ['click'],
  template:
    '<button v-bind="$attrs" :disabled="disabled" @click="$emit(\'click\', $event)"><slot /></button>'
})

const InputStub = defineComponent({
  name: 'Input',
  props: {
    modelValue: { type: [String, Number], default: '' }
  },
  emits: ['update:modelValue'],
  template:
    '<input class="input-stub" v-bind="$attrs" :value="modelValue ?? \'\'" @input="$emit(\'update:modelValue\', $event.target.value)" />'
})

const SelectStub = defineComponent({
  name: 'Select',
  props: {
    modelValue: { type: [String, Boolean], default: undefined }
  },
  emits: ['update:modelValue'],
  template: '<div class="select-stub" :data-model-value="String(modelValue ?? \'\')"><slot /></div>'
})

const SwitchStub = defineComponent({
  name: 'Switch',
  props: {
    modelValue: { type: Boolean, default: false },
    disabled: { type: Boolean, default: false }
  },
  emits: ['update:modelValue'],
  template:
    '<button class="switch-stub" v-bind="$attrs" :data-model-value="String(modelValue)" :disabled="disabled" @click="$emit(\'update:modelValue\', !modelValue)" />'
})

const createAcpConfigState = (
  overrides: Partial<AcpConfigState> = {},
  modelValue = 'gpt-5'
): AcpConfigState => ({
  source: 'configOptions',
  options: [
    {
      id: 'model',
      label: 'Model',
      type: 'select',
      category: 'model',
      currentValue: modelValue,
      options: [
        { value: 'gpt-5', label: 'gpt-5' },
        { value: 'gpt-5-mini', label: 'gpt-5-mini' }
      ]
    },
    {
      id: 'thought_level',
      label: 'Thought Level',
      type: 'select',
      category: 'thought_level',
      currentValue: 'medium',
      options: [
        { value: 'low', label: 'low' },
        { value: 'medium', label: 'medium' },
        { value: 'high', label: 'high' }
      ]
    },
    {
      id: 'mode',
      label: 'Mode',
      type: 'select',
      category: 'mode',
      currentValue: 'code',
      options: [
        { value: 'code', label: 'code' },
        { value: 'ask', label: 'ask' }
      ]
    },
    {
      id: 'safe_edits',
      label: 'Safe Edits',
      type: 'boolean',
      currentValue: true
    }
  ],
  ...overrides
})

const createOverflowAcpConfigState = (): AcpConfigState => ({
  source: 'configOptions',
  options: [
    ...createAcpConfigState().options,
    {
      id: 'extra_select',
      label: 'Extra Select',
      type: 'select',
      currentValue: 'strict',
      options: [
        { value: 'strict', label: 'Strict' },
        { value: 'relaxed', label: 'Relaxed' }
      ]
    },
    {
      id: 'extra_toggle',
      label: 'Extra Toggle',
      type: 'boolean',
      currentValue: false
    }
  ]
})

const setup = async (options: SetupOptions = {}) => {
  vi.resetModules()

  const extraModelGroups = options.extraModelGroups ?? []
  const normalizedExtraModelGroups = extraModelGroups.map((group) => ({
    ...group,
    apiType: group.apiType ?? (group.providerId === 'new-api' ? 'new-api' : 'openai-compatible'),
    models: group.models.map((model) => {
      if (
        options.capabilityProviderId === 'anthropic' &&
        group.providerId === 'new-api' &&
        !model.endpointType
      ) {
        return {
          ...model,
          endpointType: 'anthropic',
          supportedEndpointTypes: ['anthropic']
        }
      }

      return model
    })
  }))
  const reasoningEffortDefault = options.reasoningEffortDefault ?? 'medium'
  const reasoningPortrait =
    options.reasoningPortrait ??
    ({
      supported: true,
      defaultEnabled: true,
      mode: 'mixed',
      budget: { min: 0, max: 8192, default: 512 },
      ...(options.supportsEffort === false
        ? {}
        : {
            effort: reasoningEffortDefault,
            effortOptions: ['minimal', 'low', 'medium', 'high'] as ReasoningEffort[]
          }),
      verbosity: 'medium',
      verbosityOptions: ['low', 'medium', 'high'] as Array<'low' | 'medium' | 'high'>
    } satisfies ReasoningPortrait)
  const temperatureCapability =
    'temperatureCapability' in options ? options.temperatureCapability : true
  const baseModelGroups = [
    {
      providerId: 'openai',
      models: [{ id: 'gpt-4', name: 'GPT-4' }]
    },
    {
      providerId: 'anthropic',
      models: [{ id: 'claude-3-5-sonnet', name: 'Claude 3.5 Sonnet' }]
    },
    {
      providerId: 'acp',
      models: [
        { id: 'acp-agent', name: 'ACP Agent' },
        { id: 'dimcode-acp', name: 'DimCode - Default' }
      ]
    }
  ]
  const modelLookup = new Map([
    ['gpt-4', { model: { id: 'gpt-4', name: 'GPT-4' } }],
    ['claude-3-5-sonnet', { model: { id: 'claude-3-5-sonnet', name: 'Claude 3.5 Sonnet' } }],
    ['acp-agent', { model: { id: 'acp-agent', name: 'ACP Agent' } }],
    ['dimcode-acp', { model: { id: 'dimcode-acp', name: 'DimCode - Default' } }]
  ])
  normalizedExtraModelGroups.forEach((group) => {
    group.models.forEach((model) => {
      modelLookup.set(model.id, { model })
    })
  })
  const isChatSelectableModel = (model: { type?: ExtraModelGroup['models'][number]['type'] }) =>
    !model.type || model.type === 'chat' || model.type === 'imageGeneration'
  const getChatSelectableModelGroups = () =>
    modelStore.enabledModels
      .filter((group) => group.providerId !== 'acp')
      .map((group) => ({
        providerId: group.providerId,
        providerName:
          normalizedExtraModelGroups.find((entry) => entry.providerId === group.providerId)
            ?.providerName ??
          (group.providerId === 'openai'
            ? 'OpenAI'
            : group.providerId === 'anthropic'
              ? 'Anthropic'
              : group.providerId),
        models: group.models.filter(isChatSelectableModel)
      }))
      .filter((group) => group.models.length > 0)

  const themeStore = reactive({
    isDark: false
  })

  const modelStore = reactive({
    initialized: options.modelStoreInitialized ?? true,
    isInitializing: false,
    initializationError: options.modelStoreInitializationError ?? null,
    initialize: vi.fn().mockImplementation(async () => {
      modelStore.isInitializing = true
      modelStore.initializationError = null
      try {
        if (options.initializeModels) {
          await options.initializeModels()
        }
        modelStore.initialized = true
      } catch (error) {
        modelStore.initialized = false
        modelStore.initializationError = error as Error
        throw error
      } finally {
        modelStore.isInitializing = false
      }
    }),
    enabledModels: [...baseModelGroups, ...normalizedExtraModelGroups],
    chatSelectableModelGroupsRevision: 0,
    get chatSelectableModelGroups() {
      return getChatSelectableModelGroups()
    },
    findChatSelectableModel: vi.fn((providerId: string, modelId: string) => {
      const groups = getChatSelectableModelGroups().filter(
        (entry) => entry.providerId === providerId
      )
      for (const group of groups) {
        const model = group.models.find((entry) => entry.id === modelId)
        if (model) {
          return { providerId, providerName: group.providerName, model }
        }
      }
      return null
    }),
    pickFirstChatSelectableModel: vi.fn(() => {
      const firstGroup = getChatSelectableModelGroups()[0]
      const firstModel = firstGroup?.models[0]
      return firstGroup && firstModel
        ? {
            providerId: firstGroup.providerId,
            providerName: firstGroup.providerName,
            model: firstModel
          }
        : null
    }),
    findModelByIdOrName: vi.fn((value: string) => modelLookup.get(value) ?? null)
  })

  const providers = [
    { id: 'openai', name: 'OpenAI', apiType: 'openai', enable: true },
    { id: 'anthropic', name: 'Anthropic', apiType: 'anthropic', enable: true },
    { id: 'acp', name: 'ACP', apiType: 'acp', enable: true }
  ].concat(
    normalizedExtraModelGroups.map((group) => ({
      id: group.providerId,
      name: group.providerName,
      apiType: group.apiType,
      enable: true
    }))
  )
  const providerStore = reactive({
    initialized: true,
    providers,
    sortedProviders: providers
  })

  const agentId = options.agentId ?? 'deepchat'
  const agentType = options.agentType ?? (agentId === 'deepchat' ? 'deepchat' : 'acp')
  const agentStore = reactive({
    selectedAgentId: agentId,
    agents: [] as Array<{ id: string; agentType: 'deepchat' | 'acp' }>,
    selectedAgent:
      agentId === 'deepchat'
        ? null
        : {
            id: agentId,
            name: 'ACP Agent',
            type: agentType,
            enabled: true
          }
  })

  const hasActiveSession = options.hasActiveSession ?? false
  const sessionStore = reactive({
    hasActiveSession,
    activeSessionId: hasActiveSession ? 's1' : null,
    activeContextOccupancy: options.contextOccupancy ?? null,
    activeSession: hasActiveSession
      ? {
          id: 's1',
          agentId: options.agentId ?? 'deepchat',
          providerId: options.activeProviderId ?? 'openai',
          modelId: options.activeModelId ?? 'gpt-4',
          projectDir: options.activeProjectDir ?? options.projectPath ?? null,
          status: 'idle',
          sessionKind: 'regular',
          orchestrationPolicy: options.activeOrchestrationPolicy ?? 'explicit'
        }
      : null,
    setSessionModel: options.setSessionModelError
      ? vi.fn().mockRejectedValue(options.setSessionModelError)
      : vi.fn().mockResolvedValue(undefined),
    synchronizeContextOccupancy: vi.fn(),
    applyConfirmedOrchestrationPolicy: vi.fn((sessionId: string, policy: OrchestrationPolicy) => {
      if (sessionStore.activeSession?.id === sessionId) {
        sessionStore.activeSession.orchestrationPolicy = policy
      }
    })
  })

  let draftGenerationSettings = { ...options.draftGenerationSettings }
  const draftStore = reactive({
    providerId: undefined as string | undefined,
    modelId: undefined as string | undefined,
    orchestrationPolicy: options.draftOrchestrationPolicy ?? ('explicit' as OrchestrationPolicy),
    permissionMode: 'full_access' as PermissionMode,
    systemPrompt: undefined as string | undefined,
    temperature: undefined as number | undefined,
    contextLength: undefined as number | undefined,
    maxTokens: undefined as number | undefined,
    thinkingBudget: undefined as number | undefined,
    reasoningEffort: undefined as ReasoningEffort | undefined,
    reasoningVisibility: undefined as 'omitted' | 'summarized' | undefined,
    verbosity: undefined as 'low' | 'medium' | 'high' | undefined,
    imageGeneration: undefined as ImageGenerationOptions | undefined,
    ...options.draftGenerationSettings,
    toGenerationSettings: vi.fn(() => ({ ...draftGenerationSettings })),
    updateGenerationSettings: vi.fn((patch: Record<string, unknown>) => {
      draftGenerationSettings = { ...draftGenerationSettings, ...patch }
      Object.assign(draftStore, patch)
    }),
    resetGenerationSettings: vi.fn(() => {
      draftGenerationSettings = {}
      draftStore.systemPrompt = undefined
      draftStore.temperature = undefined
      draftStore.contextLength = undefined
      draftStore.maxTokens = undefined
      draftStore.thinkingBudget = undefined
      draftStore.reasoningEffort = undefined
      draftStore.reasoningVisibility = undefined
      draftStore.verbosity = undefined
      draftStore.imageGeneration = undefined
    })
  })

  const projectStore = reactive({
    selectedProject: options.projectPath
      ? {
          path: options.projectPath
        }
      : null
  })

  const configService = {
    getSetting: vi.fn().mockImplementation((key: string) => {
      if (key === 'preferredModel') {
        return Promise.resolve(options.preferredModel)
      }
      if (key === 'defaultModel') {
        return Promise.resolve(options.defaultModel ?? { providerId: 'openai', modelId: 'gpt-4' })
      }
      return Promise.resolve(undefined)
    }),
    setSetting: vi.fn().mockResolvedValue(undefined),
    resolveDeepChatAgentConfig: vi.fn().mockResolvedValue({
      defaultModelPreset: undefined,
      defaultProjectPath: undefined,
      systemPrompt: 'Default prompt',
      permissionMode: 'full_access',
      disabledAgentTools: [],
      subagentEnabled: false
    }),
    getDefaultSystemPrompt: vi.fn().mockResolvedValue('Default prompt'),
    getSystemPrompts: vi.fn().mockResolvedValue([
      {
        id: 'preset-default',
        name: 'Preset Default',
        content: 'Default prompt'
      }
    ])
  }

  const modelClient = {
    onModelsChanged: vi.fn(() => vi.fn()),
    getModelConfig: vi.fn().mockResolvedValue({
      temperature: 0.7,
      contextLength: 16000,
      maxTokens: 4096,
      thinkingBudget: 512,
      reasoningEffort: reasoningEffortDefault,
      reasoningVisibility: undefined,
      verbosity: 'medium',
      ...options.modelConfig
    }),
    getCapabilities: vi
      .fn()
      .mockImplementation(({ providerId, modelId }: { providerId: string; modelId: string }) => {
        if (options.capabilityRequestError) {
          return Promise.reject(options.capabilityRequestError)
        }

        return Promise.resolve({
          mediaSettings: options.mediaSettings ?? { image: false, video: false },
          identity: {
            providerId: options.capabilityProviderId ?? providerId,
            requestModelId: modelId,
            catalogMatched: false,
            catalogModelId: null
          },
          requestPolicy: options.requestPolicy ?? {
            temperature:
              options.temperatureCapability === false ? { mode: 'omit' } : { mode: 'passthrough' },
            topP:
              (options.capabilityProviderId ?? providerId) === 'anthropic' &&
              options.temperatureCapability === false
                ? { mode: 'omit' }
                : { mode: 'passthrough' },
            reasoning: { mode: 'passthrough' }
          },
          supportsAudioInput: false,
          supportsReasoning: reasoningPortrait?.supported ?? true,
          reasoningPortrait,
          thinkingBudgetRange: reasoningPortrait?.budget ?? {},
          supportsSearch: false,
          searchDefaults: {},
          supportsTemperatureControl: temperatureCapability !== false,
          temperatureCapability,
          supportsReasoningEffort: options.supportsEffort !== false,
          reasoningEffortDefault,
          supportsVerbosity: true,
          verbosityDefault: 'medium'
        })
      })
  }

  const baseSessionSettings: TestGenerationSettings = {
    systemPrompt: 'Default prompt',
    temperature: 0.7,
    contextLength: 16000,
    maxTokens: 4096,
    thinkingBudget: 512,
    reasoningEffort: 'medium',
    reasoningVisibility: undefined,
    verbosity: 'medium',
    ...options.sessionSettings
  }

  const sessionSettingsResult =
    options.sessionSettings === null ? null : ({ ...baseSessionSettings } as TestGenerationSettings)
  let acpConfigOptionsReadyHandler:
    | ((payload: {
        conversationId?: string
        agentId: string
        workdir: string
        configState: AcpConfigState
        version: number
      }) => void)
    | undefined

  const agentSessionPresenter = {
    getPermissionMode: vi.fn().mockResolvedValue(options.activePermissionMode ?? 'full_access'),
    setPermissionMode: vi.fn().mockResolvedValue(undefined),
    getSessionGenerationSettings: vi.fn().mockResolvedValue(sessionSettingsResult),
    getAcpSessionConfigOptions: vi.fn().mockResolvedValue(options.acpSessionConfig ?? null),
    setAcpSessionConfigOption: vi
      .fn()
      .mockImplementation(async (_sessionId: string, configId: string, value: string | boolean) => {
        const currentState = options.acpSessionConfig ?? createAcpConfigState()
        return {
          ...currentState,
          options: currentState.options.map((option) =>
            option.id === configId ? { ...option, currentValue: value } : option
          )
        } satisfies AcpConfigState
      }),
    updateSessionGenerationSettings: vi
      .fn()
      .mockImplementation((_: string, patch: any) =>
        Promise.resolve({ ...baseSessionSettings, ...patch })
      ),
    onAcpConfigOptionsReady: vi.fn(
      (
        listener: (payload: {
          conversationId?: string
          agentId: string
          workdir: string
          configState: AcpConfigState
          version: number
        }) => void
      ) => {
        acpConfigOptionsReadyHandler = listener
        return () => {
          if (acpConfigOptionsReadyHandler === listener) {
            acpConfigOptionsReadyHandler = undefined
          }
        }
      }
    )
  }

  const providerRuntime = {
    warmupAcpProcess: vi.fn().mockResolvedValue(undefined),
    getAcpProcessConfigOptions: vi.fn().mockResolvedValue(options.acpProcessConfig ?? null)
  }

  const emitAcpConfigOptionsReady = (payload: {
    conversationId?: string
    agentId: string
    workdir: string
    configState: AcpConfigState
  }) => {
    acpConfigOptionsReadyHandler?.({
      ...payload,
      version: Date.now()
    })
  }
  const startupDeferredTasks: Array<() => void | Promise<void>> = []
  const onboardingClient = {
    getState: vi.fn().mockResolvedValue({
      version: 1,
      status: 'idle',
      startedAt: null,
      completedAt: null,
      lastActiveAt: 1,
      currentStepId: null,
      steps: []
    }),
    setStepStatus: vi.fn().mockResolvedValue({
      version: 1,
      status: 'completed',
      startedAt: 1,
      completedAt: 2,
      lastActiveAt: 2,
      currentStepId: null,
      steps: []
    }),
    complete: vi.fn().mockResolvedValue({
      version: 1,
      status: 'completed',
      startedAt: 1,
      completedAt: 2,
      lastActiveAt: 2,
      currentStepId: null,
      steps: []
    })
  }
  const orchestrationClient = {
    getCapability: options.orchestrationCapabilityError
      ? vi.fn().mockRejectedValue(options.orchestrationCapabilityError)
      : vi.fn().mockResolvedValue(options.orchestrationCapability ?? { available: true }),
    setPolicy: options.setOrchestrationPolicyError
      ? vi.fn().mockRejectedValue(options.setOrchestrationPolicyError)
      : vi.fn().mockImplementation((_sessionId: string, policy: OrchestrationPolicy) =>
          Promise.resolve({
            applied: true,
            policy,
            capability: options.orchestrationCapability ?? { available: true }
          })
        )
  }

  vi.doMock('@/stores/theme', () => ({
    useThemeStore: () => themeStore
  }))
  vi.doMock('@/stores/modelStore', () => ({
    useModelStore: () => modelStore
  }))
  vi.doMock('@/stores/providerStore', () => ({
    useProviderStore: () => providerStore
  }))
  vi.doMock('@/stores/ui/agent', () => ({
    useAgentStore: () => agentStore
  }))
  vi.doMock('@/stores/ui/session', () => ({
    useSessionStore: () => sessionStore
  }))
  vi.doMock('@/features/chat-session/store', () => ({
    useChatSessionStore: () => sessionStore
  }))
  vi.doMock('@/stores/ui/draft', () => ({
    useDraftStore: () => draftStore
  }))
  vi.doMock('@/stores/ui/project', () => ({
    useProjectStore: () => projectStore
  }))
  vi.doMock('@api/ConfigClient', () => ({
    createConfigClient: vi.fn(() => configService)
  }))
  vi.doMock('@api/ModelClient', () => ({
    createModelClient: vi.fn(() => modelClient)
  }))
  vi.doMock('@api/OnboardingClient', () => ({
    createOnboardingClient: vi.fn(() => onboardingClient)
  }))
  vi.doMock('@api/ProviderClient', () => ({
    createProviderClient: vi.fn(() => providerRuntime)
  }))
  vi.doMock('@api/SessionClient', () => ({
    createSessionClient: vi.fn(() => agentSessionPresenter)
  }))
  vi.doMock('@api/OrchestrationClient', () => ({
    createOrchestrationClient: vi.fn(() => orchestrationClient)
  }))
  vi.doMock('@/lib/startupDeferred', () => ({
    scheduleStartupDeferredTask: vi.fn((task: () => void | Promise<void>) => {
      if (options.deferStartupTasks) {
        startupDeferredTasks.push(task)
      } else {
        void task()
      }
      return () => {}
    })
  }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      locale: ref('en-US'),
      t: (key: string) => key
    })
  }))
  vi.doMock('@iconify/vue', () => ({
    Icon: defineComponent({
      name: 'Icon',
      props: {
        icon: { type: String, default: '' }
      },
      template: '<span class="icon-stub" :data-icon="icon" />'
    })
  }))
  vi.doMock('@/components/chat-input/McpIndicator.vue', () => ({
    default: defineComponent({
      name: 'McpIndicator',
      props: {
        showSystemPromptSection: { type: Boolean, default: false },
        subagentsAvailable: { type: Boolean, default: false }
      },
      template: `
        <div
          class="mcp-indicator-stub"
          :data-show-system-prompt-section="String(showSystemPromptSection)"
          :data-subagents-available="String(subagentsAvailable)"
        >
          <div class="generation-settings-slot">
            <slot name="generation-settings" />
          </div>
        </div>
      `
    })
  }))

  const ChatStatusBar = (await import('@/components/chat/ChatStatusBar.vue')).default
  const wrapper = mount(ChatStatusBar, {
    props: {
      showAgentBadge: options.showAgentBadge ?? true,
      acpDraftSessionId: options.acpDraftSessionId ?? null
    },
    global: {
      stubs: {
        DcButton: ButtonStub,
        Collapsible: passthrough('Collapsible'),
        CollapsibleContent: passthrough('CollapsibleContent'),
        CollapsibleTrigger: passthrough('CollapsibleTrigger'),
        Input: InputStub,
        DropdownMenu: passthrough('DropdownMenu'),
        DropdownMenuContent: passthrough('DropdownMenuContent'),
        DropdownMenuItem: clickablePassthrough('DropdownMenuItem'),
        DropdownMenuTrigger: passthrough('DropdownMenuTrigger'),
        Popover: passthrough('Popover'),
        PopoverContent: passthrough('PopoverContent'),
        PopoverTrigger: passthrough('PopoverTrigger'),
        Select: SelectStub,
        SelectContent: passthrough('SelectContent'),
        SelectItem: passthrough('SelectItem'),
        SelectTrigger: passthrough('SelectTrigger'),
        SelectValue: passthrough('SelectValue'),
        Switch: SwitchStub,
        ModelIcon: defineComponent({
          name: 'ModelIcon',
          props: {
            modelId: { type: String, default: '' }
          },
          template: '<div class="model-icon-stub" :data-model-id="modelId" />'
        })
      }
    }
  })

  await flushPromises()

  return {
    wrapper,
    agentSessionPresenter,
    providerRuntime,
    modelClient,
    modelStore,
    agentStore,
    sessionStore,
    draftStore,
    configService,
    projectStore,
    orchestrationClient,
    emitAcpConfigOptionsReady,
    flushStartupDeferredTasks: async () => {
      while (startupDeferredTasks.length > 0) {
        const task = startupDeferredTasks.shift()
        if (task) {
          await task()
        }
      }
      await flushPromises()
    }
  }
}

const findNumericInput = (wrapper: Awaited<ReturnType<typeof setup>>['wrapper'], control: string) =>
  wrapper.find(`input[data-setting-control="${control}"]`)

const findNumericButton = (
  wrapper: Awaited<ReturnType<typeof setup>>['wrapper'],
  control: string,
  action: 'increment' | 'decrement'
) => wrapper.find(`button[data-setting-control="${control}"][data-setting-action="${action}"]`)

const findThinkingBudgetToggle = (wrapper: Awaited<ReturnType<typeof setup>>['wrapper']) =>
  wrapper.find('.switch-stub[data-setting-control="thinkingBudget-toggle"]')

const findInterleavedThinkingToggle = (wrapper: Awaited<ReturnType<typeof setup>>['wrapper']) =>
  wrapper.find('.switch-stub[data-setting-control="forceInterleavedThinkingCompat-toggle"]')
const commitNumericInput = async (
  wrapper: Awaited<ReturnType<typeof setup>>['wrapper'],
  control: string,
  value: string
) => {
  const input = findNumericInput(wrapper, control)
  await input.trigger('focus')
  await input.setValue(value)
  await input.trigger('blur')
}

describe('ChatStatusBar model and session panels', () => {
  it('seeds, validates and steps budget overrides within the model range', async () => {
    const { wrapper, draftStore } = await setup({
      hasActiveSession: false,
      modelConfig: { reasoningEffort: undefined, thinkingBudget: undefined },
      reasoningPortrait: {
        supported: true,
        mode: 'effort',
        effortOptions: ['low', 'high'],
        budgetExclusiveWithEffort: true,
        budget: { min: 1024, max: 1300, off: 0 }
      }
    })
    await findThinkingBudgetToggle(wrapper).trigger('click')
    expect(draftStore.thinkingBudget).toBe(1024)
    expect(
      findNumericButton(wrapper, 'thinkingBudget', 'decrement').attributes('disabled')
    ).toBeDefined()

    for (const [value, message] of [
      ['1023', 'settings.model.modelConfig.thinkingBudget.validation.minValue'],
      ['1301', 'settings.model.modelConfig.thinkingBudget.validation.maxValue'],
      ['1100.5', 'chat.advancedSettings.validation.nonNegativeInteger']
    ]) {
      draftStore.updateGenerationSettings.mockClear()
      await commitNumericInput(wrapper, 'thinkingBudget', value)
      expect(draftStore.updateGenerationSettings).not.toHaveBeenCalled()
      expect(draftStore.thinkingBudget).toBe(1024)
      const input = findNumericInput(wrapper, 'thinkingBudget')
      expect((input.element as HTMLInputElement).value).toBe(value)
      expect(input.attributes('aria-invalid')).toBe('true')
      expect(wrapper.get(`#${input.attributes('aria-describedby')}`).text()).toBe(message)
    }

    await commitNumericInput(wrapper, 'thinkingBudget', '1299')
    expect(draftStore.thinkingBudget).toBe(1299)
    expect(findNumericInput(wrapper, 'thinkingBudget').attributes('aria-invalid')).toBe('false')
    await findNumericButton(wrapper, 'thinkingBudget', 'increment').trigger('click')
    expect(draftStore.thinkingBudget).toBe(1300)
    expect(
      findNumericButton(wrapper, 'thinkingBudget', 'increment').attributes('disabled')
    ).toBeDefined()

    await commitNumericInput(wrapper, 'thinkingBudget', '1025')
    await findNumericButton(wrapper, 'thinkingBudget', 'decrement').trigger('click')
    expect(draftStore.thinkingBudget).toBe(1024)
    await commitNumericInput(wrapper, 'thinkingBudget', '0')
    expect(draftStore.thinkingBudget).toBe(0)
    await findNumericButton(wrapper, 'thinkingBudget', 'increment').trigger('click')
    expect(draftStore.thinkingBudget).toBe(1024)
    wrapper.unmount()
  })

  it('does not label an old session budget as active on an effort-only transport', async () => {
    const { wrapper } = await setup({
      hasActiveSession: true,
      sessionSettings: { thinkingBudget: 8192, reasoningEffort: undefined },
      reasoningPortrait: {
        supported: true,
        mode: 'effort',
        effort: 'xhigh',
        effortOptions: ['none', 'low', 'medium', 'xhigh'],
        budgetExclusiveWithEffort: true
      }
    })
    expect(wrapper.get('[data-testid="orchestration-control"]').text()).toContain(
      'chat.advancedSettings.useDefault'
    )
    expect(wrapper.find('[data-setting-control="thinkingBudget-toggle"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('restores explicit draft clears instead of showing the model effort default', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      modelConfig: { reasoningEffort: 'low', thinkingBudget: undefined },
      draftGenerationSettings: { reasoningEffort: undefined, thinkingBudget: undefined },
      reasoningPortrait: {
        supported: true,
        mode: 'effort',
        effort: 'xhigh',
        effortOptions: ['none', 'low', 'medium', 'xhigh'],
        budgetExclusiveWithEffort: true,
        budget: { min: 0, max: 262144 }
      }
    })
    expect((wrapper.vm as any).effectiveReasoningEffortValue).toBe('__default')
    expect(wrapper.get('[data-testid="orchestration-control"]').text()).toContain(
      'chat.advancedSettings.useDefault'
    )
    wrapper.unmount()
  })

  it('switches between default, effort and advanced budget without retaining the counterpart', async () => {
    const { wrapper, draftStore } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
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
    expect(vm.effectiveReasoningEffortValue).toBe('__default')
    expect(
      wrapper
        .findAll('[data-reasoning-effort]')
        .map((node) => node.attributes('data-reasoning-effort'))
    ).toEqual(['__default', 'none', 'low', 'medium', 'xhigh'])
    await wrapper.find('[data-reasoning-effort="low"]').trigger('click')
    expect(vm.localSettings.reasoningEffort).toBe('low')
    expect(vm.localSettings.thinkingBudget).toBeUndefined()
    await wrapper.find('[data-setting-control="thinkingBudget-toggle"]').trigger('click')
    expect(vm.localSettings.reasoningEffort).toBeUndefined()
    expect(vm.localSettings.thinkingBudget).toBe(0)
    expect(vm.reasoningEffortDisplayLabel).toBe('chat.advancedSettings.thinkingBudget')
    await wrapper.find('[data-reasoning-effort="__default"]').trigger('click')
    await vi.waitFor(() => expect(draftStore.updateGenerationSettings).toHaveBeenCalled())
    expect(draftStore.updateGenerationSettings).toHaveBeenLastCalledWith({
      reasoningEffort: undefined,
      thinkingBudget: undefined
    })
    wrapper.unmount()
  })

  it('shows provider-measured context occupancy for an active DeepChat session', async () => {
    const { wrapper } = await setup({
      hasActiveSession: true,
      contextOccupancy: {
        freshness: 'current',
        source: 'provider',
        occupiedTokens: 750,
        contextWindowTokens: 1_000,
        requestSeq: 2,
        manifestEntryId: 10,
        providerAttemptEntryId: 11,
        measuredAt: 100
      }
    })

    const occupancy = wrapper.get('[data-testid="context-occupancy"]')
    expect(occupancy.attributes('tabindex')).toBe('0')
    expect(occupancy.text()).toContain('75%')
    expect(occupancy.attributes('data-freshness')).toBe('current')
    expect(occupancy.attributes('data-source')).toBe('provider')
    expect(occupancy.attributes('title')).toContain('chat.contextOccupancy.provider')
  })

  it('does not present a stale estimate as current occupancy', async () => {
    const { wrapper } = await setup({
      hasActiveSession: true,
      contextOccupancy: {
        freshness: 'stale',
        source: 'estimated',
        occupiedTokens: 1_250,
        contextWindowTokens: 1_000,
        requestSeq: 2,
        manifestEntryId: 10,
        providerAttemptEntryId: null,
        measuredAt: 100
      }
    })

    const occupancy = wrapper.get('[data-testid="context-occupancy"]')
    expect(occupancy.text()).toContain('—')
    expect(occupancy.text()).not.toContain('125%')
    expect(occupancy.attributes('data-freshness')).toBe('stale')
    expect(occupancy.attributes('data-source')).toBe('estimated')
    expect(occupancy.attributes('title')).toContain('chat.contextOccupancy.stale')
    expect(occupancy.get('span[style]').attributes('style')).toContain('width: 0%')
    expect(occupancy.find('[data-icon="lucide:clock-3"]').exists()).toBe(true)
  })

  it('visually distinguishes a current estimate from provider-measured occupancy', async () => {
    const { wrapper } = await setup({
      hasActiveSession: true,
      contextOccupancy: {
        freshness: 'current',
        source: 'estimated',
        occupiedTokens: 750,
        contextWindowTokens: 1_000,
        requestSeq: 2,
        manifestEntryId: 10,
        providerAttemptEntryId: null,
        measuredAt: 100
      }
    })

    expect(wrapper.get('[data-testid="context-occupancy"]').text()).toContain('≈75%')
  })

  it('hides unavailable context occupancy', async () => {
    const { wrapper } = await setup({
      hasActiveSession: true,
      contextOccupancy: {
        freshness: 'unavailable',
        source: null,
        occupiedTokens: null,
        contextWindowTokens: null,
        requestSeq: null,
        manifestEntryId: null,
        providerAttemptEntryId: null,
        measuredAt: null
      }
    })

    expect(wrapper.find('[data-testid="context-occupancy"]').exists()).toBe(false)
  })

  it('does not show DeepChat occupancy evidence for an ACP session', async () => {
    const { wrapper } = await setup({
      agentId: 'acp-agent',
      agentType: 'acp',
      hasActiveSession: true,
      activeProviderId: 'acp',
      contextOccupancy: {
        freshness: 'current',
        source: 'provider',
        occupiedTokens: 750,
        contextWindowTokens: 1_000,
        requestSeq: 2,
        manifestEntryId: 10,
        providerAttemptEntryId: 11,
        measuredAt: 100
      }
    })

    expect(wrapper.find('[data-testid="context-occupancy"]').exists()).toBe(false)
  })

  it('shows DeepChat occupancy when the agent uses an ACP provider', async () => {
    const { wrapper } = await setup({
      agentId: 'compatible-agent',
      agentType: 'deepchat',
      hasActiveSession: true,
      activeProviderId: 'acp',
      activeModelId: 'compatible-model',
      contextOccupancy: {
        freshness: 'current',
        source: 'provider',
        occupiedTokens: 750,
        contextWindowTokens: 1_000,
        requestSeq: 2,
        manifestEntryId: 10,
        providerAttemptEntryId: 11,
        measuredAt: 100
      }
    })

    expect(wrapper.get('[data-testid="context-occupancy"]').text()).toContain('75%')
  })

  it('keeps reasoning effort visible while toggling proactive collaboration for a draft', async () => {
    const { wrapper, draftStore, orchestrationClient } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      orchestrationCapability: { available: true }
    })

    const trigger = wrapper.get('[data-testid="orchestration-control"]')
    expect(trigger.text()).toContain('settings.model.modelConfig.reasoningEffort.options.medium')
    expect(trigger.attributes('aria-pressed')).toBe('false')
    expect(orchestrationClient.getCapability).toHaveBeenCalledWith({ agentId: 'deepchat' })
    expect(wrapper.get('.mcp-indicator-stub').attributes('data-subagents-available')).toBe('true')

    await wrapper.get('[data-testid="proactive-collaboration-toggle"]').trigger('click')
    await flushPromises()

    expect(draftStore.orchestrationPolicy).toBe('proactive')
    expect(orchestrationClient.getCapability).toHaveBeenCalledTimes(2)
    expect(trigger.attributes('aria-pressed')).toBe('true')
    expect(
      trigger
        .findAll('.icon-stub')
        .some((icon) => icon.attributes('data-icon') === 'lucide:git-fork')
    ).toBe(true)
  })

  it('shows the main-owned reason when proactive collaboration is unavailable', async () => {
    const { wrapper } = await setup({
      orchestrationCapability: { available: false, reason: 'subagents_disabled' }
    })

    expect(
      wrapper.get('[data-testid="proactive-collaboration-toggle"]').attributes()
    ).toHaveProperty('disabled')
    expect(wrapper.get('[data-testid="orchestration-capability-message"]').text()).toBe(
      'chat.orchestration.proactive.reasons.subagents_disabled'
    )
    expect(wrapper.get('.mcp-indicator-stub').attributes('data-subagents-available')).toBe('false')
  })

  it('persists proactive policy through main for an active session', async () => {
    const { wrapper, sessionStore, orchestrationClient } = await setup({
      hasActiveSession: true,
      activeOrchestrationPolicy: 'explicit'
    })

    await wrapper.get('[data-testid="proactive-collaboration-toggle"]').trigger('click')
    await flushPromises()

    expect(orchestrationClient.setPolicy).toHaveBeenCalledWith('s1', 'proactive')
    expect(sessionStore.applyConfirmedOrchestrationPolicy).toHaveBeenCalledWith('s1', 'proactive')
    expect(sessionStore.activeSession?.orchestrationPolicy).toBe('proactive')
  })

  it('keeps proactive policy unchanged when persistence fails', async () => {
    const { wrapper, sessionStore } = await setup({
      hasActiveSession: true,
      activeOrchestrationPolicy: 'explicit',
      setOrchestrationPolicyError: new Error('write failed')
    })

    await wrapper.get('[data-testid="proactive-collaboration-toggle"]').trigger('click')
    await flushPromises()

    expect(sessionStore.applyConfirmedOrchestrationPolicy).not.toHaveBeenCalled()
    expect(sessionStore.activeSession?.orchestrationPolicy).toBe('explicit')
    expect(wrapper.get('[data-testid="orchestration-capability-message"]').text()).toBe(
      'chat.orchestration.proactive.reasons.agent_policy_unavailable'
    )
  })

  it('allows disabling proactive policy after capability becomes unavailable', async () => {
    const { wrapper, sessionStore, orchestrationClient } = await setup({
      hasActiveSession: true,
      activeOrchestrationPolicy: 'proactive',
      orchestrationCapability: { available: false, reason: 'subagents_disabled' }
    })
    const toggle = wrapper.get('[data-testid="proactive-collaboration-toggle"]')

    expect(toggle.attributes()).not.toHaveProperty('disabled')
    await toggle.trigger('click')
    await flushPromises()

    expect(orchestrationClient.setPolicy).toHaveBeenCalledWith('s1', 'explicit')
    expect(sessionStore.activeSession?.orchestrationPolicy).toBe('explicit')
  })

  it('hides collaboration policy for direct ACP but keeps it for DeepChat over ACP', async () => {
    const directAcp = await setup({ agentId: 'acp-agent' })
    expect(directAcp.wrapper.find('[data-testid="orchestration-control"]').exists()).toBe(false)

    const compatibleDeepChat = await setup({
      agentId: 'compatible-agent',
      agentType: 'deepchat',
      hasActiveSession: true,
      activeProviderId: 'acp',
      activeModelId: 'compatible-model'
    })
    expect(compatibleDeepChat.wrapper.find('[data-testid="orchestration-control"]').exists()).toBe(
      true
    )
    expect(compatibleDeepChat.orchestrationClient.getCapability).toHaveBeenCalledWith({
      sessionId: 's1'
    })
  })

  it('keeps reasoning controls independent from orchestration ownership', async () => {
    const { wrapper } = await setup({
      agentId: 'acp-agent',
      agentType: 'acp',
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4'
    })

    expect(wrapper.get('[data-testid="orchestration-control"]').text()).toContain(
      'settings.model.modelConfig.reasoningEffort.options.medium'
    )
    expect(wrapper.find('[data-testid="proactive-collaboration-toggle"]').exists()).toBe(false)
  })

  it(
    'passes system prompt section to the unified session panel in deepchat and hides it in ACP',
    async () => {
      const deepchat = await setup({ agentId: 'deepchat', hasActiveSession: false })
      expect(
        deepchat.wrapper.find('.mcp-indicator-stub').attributes('data-show-system-prompt-section')
      ).toBe('true')
      expect(deepchat.wrapper.text()).toContain('chat.permissionMode.fullAccess')

      const acp = await setup({ agentId: 'acp-agent', hasActiveSession: false })
      expect(
        acp.wrapper.find('.mcp-indicator-stub').attributes('data-show-system-prompt-section')
      ).toBe('false')
      expect(acp.wrapper.text()).not.toContain('chat.permissionMode.fullAccess')
    },
    TEST_TIMEOUT_MS
  )

  it('renders the auto approve permission mode for active sessions', async () => {
    const { wrapper, agentSessionPresenter } = await setup({
      agentId: 'deepchat',
      hasActiveSession: true,
      activePermissionMode: 'auto_approve'
    })

    expect(agentSessionPresenter.getPermissionMode).toHaveBeenCalledWith('s1')
    expect(wrapper.text()).toContain('chat.permissionMode.autoApprove')
  })

  it('selects auto approve permission mode for active sessions', async () => {
    const { wrapper, agentSessionPresenter } = await setup({
      agentId: 'deepchat',
      hasActiveSession: true
    })

    const item = wrapper
      .findAllComponents({ name: 'DropdownMenuItem' })
      .find((candidate) => candidate.text().includes('chat.permissionMode.autoApprove'))
    expect(item).toBeTruthy()
    await item!.trigger('click')
    await flushPromises()

    expect(agentSessionPresenter.setPermissionMode).toHaveBeenCalledWith('s1', 'auto_approve')
  })

  it('does not expose Session-level Subagent controls through the unified tools panel', async () => {
    const { wrapper } = await setup({ agentId: 'deepchat', hasActiveSession: true })
    const indicator = wrapper.get('.mcp-indicator-stub')

    expect(indicator.attributes()).not.toHaveProperty('data-show-subagent-toggle')
    expect(indicator.attributes()).not.toHaveProperty('data-subagent-enabled')
    expect(wrapper.find('.mcp-subagents-toggle-stub').exists()).toBe(false)
  })

  it('shows loading state and hides partial model groups before full initialization completes', async () => {
    const { wrapper } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      modelStoreInitialized: false
    })

    expect(wrapper.find('[data-model-picker-state="loading"]').exists()).toBe(true)
    expect(wrapper.find('[data-model-search-input="true"]').exists()).toBe(false)
    expect(wrapper.text()).toContain('common.loading')
    expect(wrapper.text()).not.toContain('gpt-4')
    expect(wrapper.text()).not.toContain('claude-3-5-sonnet')
  })

  it('shows retry state after initialization failure and retries on demand', async () => {
    const { wrapper, modelStore } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      modelStoreInitialized: false,
      modelStoreInitializationError: new Error('init failed')
    })

    expect(wrapper.find('[data-model-picker-state="error"]').exists()).toBe(true)
    expect(wrapper.text()).toContain('model.error.loadFailed')

    await wrapper.get('[data-model-picker-state="error"] button').trigger('click')
    await flushPromises()

    expect(modelStore.initialize).toHaveBeenCalledTimes(1)
  })

  it('shows no model for a session whose provider was retired', async () => {
    const { wrapper } = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai-codex',
      activeModelId: 'gpt-5-codex'
    })

    expect((wrapper.vm as any).displayModelText).toBe('common.selectModel')
    expect(wrapper.text()).not.toContain('gpt-5-codex')
  })

  it('shows no model for a session whose model is no longer enabled', async () => {
    const { wrapper } = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-5-codex'
    })

    expect((wrapper.vm as any).displayModelText).toBe('common.selectModel')
    expect((wrapper.vm as any).displayIconId).not.toBe('anthropic')
    expect(wrapper.text()).not.toContain('gpt-5-codex')
  })

  it('keeps the model picker limited to search and model selection', async () => {
    const { wrapper } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      defaultModel: { providerId: 'openai', modelId: 'gpt-4' },
      preferredModel: { providerId: 'openai', modelId: 'gpt-4' }
    })

    expect((wrapper.vm as any).displayModelText).toBe('gpt-4')
    expect(wrapper.text()).toContain('gpt-4')
    expect(wrapper.text()).toContain('claude-3-5-sonnet')
    expect(wrapper.text()).not.toContain('GPT-4')
    expect(wrapper.text()).not.toContain('Claude 3.5 Sonnet')

    expect(wrapper.findAll('button[title="chat.advancedSettings.button"]')).toHaveLength(0)
    expect(
      wrapper
        .findAll('.icon-stub')
        .some((icon) => icon.attributes('data-icon') === 'lucide:chevron-right')
    ).toBe(false)
    expect(wrapper.find('[data-testid="generation-settings-trigger"]').exists()).toBe(true)
    expect(wrapper.get('.generation-settings-slot').text()).toContain(
      'chat.advancedSettings.contextLength'
    )
    expect(wrapper.get('.generation-settings-slot').text()).not.toContain(
      'settings.model.modelConfig.reasoningEffort.label'
    )
  })

  it('filters embedding and rerank models out of the chat model list', async () => {
    const { wrapper } = await setup({
      extraModelGroups: [
        {
          providerId: 'new-api',
          providerName: 'New API',
          models: [
            { id: 'text-embedding-3-large', name: 'Embedding', type: 'embedding' },
            { id: 'bge-rerank-v2', name: 'Rerank', type: 'rerank' },
            { id: 'gpt-4.1', name: 'GPT-4.1', type: 'chat' },
            { id: 'gpt-image-2', name: 'GPT Image 2', type: 'imageGeneration' }
          ]
        }
      ]
    })

    const filteredGroups = (wrapper.vm as any).filteredModelGroups as Array<{
      providerId: string
      models: Array<{ id: string }>
    }>
    const newApiGroup = filteredGroups.find((group) => group.providerId === 'new-api')

    expect(newApiGroup?.models.map((model) => model.id)).toEqual(['gpt-4.1', 'gpt-image-2'])
    expect(wrapper.text()).not.toContain('text-embedding-3-large')
    expect(wrapper.text()).not.toContain('bge-rerank-v2')
  })

  it('shows Ollama chat models in the picker while filtering Ollama embedding models out', async () => {
    const { wrapper } = await setup({
      extraModelGroups: [
        {
          providerId: 'ollama',
          providerName: 'Ollama',
          models: [
            { id: 'deepseek-r1:1.5b', name: 'DeepSeek R1', type: 'chat' },
            { id: 'nomic-embed-text:latest', name: 'Nomic Embed', type: 'embedding' }
          ]
        }
      ]
    })

    const filteredGroups = (wrapper.vm as any).filteredModelGroups as Array<{
      providerId: string
      models: Array<{ id: string }>
    }>
    const ollamaGroup = filteredGroups.find((group) => group.providerId === 'ollama')

    expect(ollamaGroup?.models.map((model) => model.id)).toEqual(['deepseek-r1:1.5b'])
    expect(wrapper.text()).toContain('deepseek-r1:1.5b')
    expect(wrapper.text()).not.toContain('nomic-embed-text:latest')
  })

  it('skips non-chat defaults and falls back to the first chat-selectable model', async () => {
    const { wrapper, draftStore } = await setup({
      extraModelGroups: [
        {
          providerId: 'new-api',
          providerName: 'New API',
          models: [{ id: 'text-embedding-3-large', name: 'Embedding', type: 'embedding' }]
        }
      ],
      defaultModel: { providerId: 'new-api', modelId: 'text-embedding-3-large' },
      preferredModel: undefined
    })

    expect(draftStore.providerId).toBe('openai')
    expect(draftStore.modelId).toBe('gpt-4')
    expect((wrapper.vm as any).displayModelText).toBe('gpt-4')
  })

  it('syncs draft model selection when the shallow model group revision changes', async () => {
    const { wrapper, modelStore, draftStore } = await setup({
      defaultModel: { providerId: 'new-api', modelId: 'gpt-4.1' },
      preferredModel: undefined,
      extraModelGroups: [
        {
          providerId: 'new-api',
          providerName: 'New API',
          models: [{ id: 'text-embedding-3-large', name: 'Embedding', type: 'embedding' }]
        }
      ]
    })

    expect(draftStore.providerId).toBe('openai')
    expect(draftStore.modelId).toBe('gpt-4')

    draftStore.providerId = undefined
    draftStore.modelId = undefined
    const newApiGroup = modelStore.enabledModels.find((group) => group.providerId === 'new-api')
    newApiGroup?.models.push({ id: 'gpt-4.1', name: 'GPT-4.1', type: 'chat' })
    modelStore.chatSelectableModelGroupsRevision += 1
    await flushPromises()

    expect(draftStore.providerId).toBe('new-api')
    expect(draftStore.modelId).toBe('gpt-4.1')
    expect((wrapper.vm as any).displayModelText).toBe('gpt-4.1')
  })
  it('shows reasoning effort controls only when model capability supports it', async () => {
    const enabled = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4',
      supportsEffort: true
    })
    await (enabled.wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    expect((enabled.wrapper.vm as any).showReasoningEffort).toBe(true)
    expect(enabled.wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.label')

    const disabled = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4',
      supportsEffort: false
    })
    await (disabled.wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    expect((disabled.wrapper.vm as any).showReasoningEffort).toBe(false)
    expect(disabled.wrapper.text()).not.toContain(
      'settings.model.modelConfig.reasoningEffort.label'
    )
  })

  it('offers Gemini levels and persists a selected level for the active session', async () => {
    vi.useFakeTimers()
    const { wrapper, agentSessionPresenter } = await setup({
      hasActiveSession: true,
      activeProviderId: 'gemini',
      activeModelId: 'gemini-3-flash-preview',
      supportsEffort: true,
      reasoningEffortDefault: 'high',
      extraModelGroups: [
        {
          providerId: 'gemini',
          providerName: 'Gemini',
          models: [{ id: 'gemini-3-flash-preview', name: 'Gemini 3 Flash' }]
        }
      ],
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true,
        mode: 'level',
        level: 'high',
        levelOptions: ['minimal', 'low', 'medium', 'high']
      }
    })
    await (wrapper.vm as any).selectModel('gemini', 'gemini-3-flash-preview')
    await flushPromises()
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.label')
    for (const level of ['minimal', 'low', 'medium', 'high']) {
      expect(wrapper.text()).toContain(
        `settings.model.modelConfig.reasoningEffort.options.${level}`
      )
    }
    ;(wrapper.vm as any).onReasoningEffortSelect('low')
    vi.advanceTimersByTime(300)
    await flushPromises()
    expect(agentSessionPresenter.updateSessionGenerationSettings).toHaveBeenCalledWith(
      expect.any(String),
      expect.objectContaining({ reasoningEffort: 'low' })
    )
    vi.runOnlyPendingTimers()
    vi.useRealTimers()
  })

  it('hides anthropic adaptive reasoning subsettings when backend reasoning is disabled', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      preferredModel: { providerId: 'anthropic', modelId: 'claude-opus-4-7' },
      defaultModel: { providerId: 'anthropic', modelId: 'claude-opus-4-7' },
      extraModelGroups: [
        {
          providerId: 'anthropic',
          providerName: 'Anthropic',
          models: [{ id: 'claude-opus-4-7', name: 'Claude Opus 4.7' }]
        }
      ],
      modelConfig: {
        reasoning: false,
        reasoningEffort: 'high',
        reasoningVisibility: 'summarized'
      },
      reasoningPortrait: {
        supported: true,
        defaultEnabled: false,
        mode: 'effort',
        effort: 'high',
        effortOptions: ['low', 'medium', 'high', 'xhigh', 'max']
      }
    })

    await (wrapper.vm as any).selectModel('anthropic', 'claude-opus-4-7')
    await flushPromises()

    expect((wrapper.vm as any).showReasoningEffort).toBe(false)
    expect((wrapper.vm as any).showReasoningVisibility).toBe(false)
    expect((wrapper.vm as any).localSettings.reasoningEffort).toBeUndefined()
    expect((wrapper.vm as any).localSettings.reasoningVisibility).toBeUndefined()
    expect(wrapper.text()).not.toContain('settings.model.modelConfig.reasoningEffort.label')
    expect(wrapper.text()).not.toContain('settings.model.modelConfig.reasoningVisibility.label')
  })

  it('shows anthropic adaptive reasoning controls when backend reasoning is enabled', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      preferredModel: { providerId: 'anthropic', modelId: 'claude-opus-4-7' },
      defaultModel: { providerId: 'anthropic', modelId: 'claude-opus-4-7' },
      extraModelGroups: [
        {
          providerId: 'anthropic',
          providerName: 'Anthropic',
          models: [{ id: 'claude-opus-4-7', name: 'Claude Opus 4.7' }]
        }
      ],
      modelConfig: {
        reasoning: true,
        reasoningEffort: 'max',
        reasoningVisibility: 'summarized'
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

    await (wrapper.vm as any).selectModel('anthropic', 'claude-opus-4-7')
    await flushPromises()

    expect((wrapper.vm as any).showReasoningEffort).toBe(true)
    expect((wrapper.vm as any).showReasoningVisibility).toBe(true)
    expect((wrapper.vm as any).localSettings.reasoningEffort).toBe('max')
    expect((wrapper.vm as any).localSettings.reasoningVisibility).toBe('summarized')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.max')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningVisibility.label')
    expect(wrapper.text()).toContain(
      'settings.model.modelConfig.reasoningVisibility.options.summarized'
    )
  })

  it('defaults always-on anthropic adaptive reasoning controls from the effective reasoning state', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      preferredModel: { providerId: 'anthropic', modelId: 'claude-fable-5' },
      defaultModel: { providerId: 'anthropic', modelId: 'claude-fable-5' },
      extraModelGroups: [
        {
          providerId: 'anthropic',
          providerName: 'Anthropic',
          models: [{ id: 'claude-fable-5', name: 'Claude Fable 5' }]
        }
      ],
      modelConfig: {
        reasoningEffort: 'high'
      },
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true,
        mode: 'effort',
        effort: 'high',
        effortOptions: ['low', 'medium', 'high', 'xhigh', 'max'],
        visibility: 'omitted'
      }
    })

    await (wrapper.vm as any).selectModel('anthropic', 'claude-fable-5')
    await flushPromises()

    expect((wrapper.vm as any).showReasoningEffort).toBe(true)
    expect((wrapper.vm as any).showReasoningVisibility).toBe(true)
    expect((wrapper.vm as any).localSettings.reasoningEffort).toBe('high')
    expect((wrapper.vm as any).localSettings.reasoningVisibility).toBe('omitted')
  })

  it('hides new-api anthropic adaptive reasoning subsettings when backend reasoning is disabled', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      capabilityProviderId: 'anthropic',
      preferredModel: { providerId: 'new-api', modelId: 'claude-opus-4-7' },
      defaultModel: { providerId: 'new-api', modelId: 'claude-opus-4-7' },
      extraModelGroups: [
        {
          providerId: 'new-api',
          providerName: 'New API',
          models: [{ id: 'claude-opus-4-7', name: 'Claude Opus 4.7' }]
        }
      ],
      modelConfig: {
        endpointType: 'anthropic',
        reasoning: false,
        reasoningEffort: 'high',
        reasoningVisibility: 'summarized'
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

    await (wrapper.vm as any).selectModel('new-api', 'claude-opus-4-7')
    await flushPromises()

    expect((wrapper.vm as any).showReasoningEffort).toBe(false)
    expect((wrapper.vm as any).showReasoningVisibility).toBe(false)
    expect((wrapper.vm as any).localSettings.reasoningEffort).toBeUndefined()
    expect((wrapper.vm as any).localSettings.reasoningVisibility).toBeUndefined()
    expect(wrapper.text()).not.toContain('settings.model.modelConfig.reasoningEffort.label')
    expect(wrapper.text()).not.toContain('settings.model.modelConfig.reasoningVisibility.label')
  })

  it('shows new-api anthropic adaptive reasoning controls when backend reasoning is enabled', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      capabilityProviderId: 'anthropic',
      preferredModel: { providerId: 'new-api', modelId: 'claude-opus-4-7' },
      defaultModel: { providerId: 'new-api', modelId: 'claude-opus-4-7' },
      extraModelGroups: [
        {
          providerId: 'new-api',
          providerName: 'New API',
          models: [{ id: 'claude-opus-4-7', name: 'Claude Opus 4.7' }]
        }
      ],
      modelConfig: {
        endpointType: 'anthropic',
        reasoning: true,
        reasoningEffort: 'max',
        reasoningVisibility: 'summarized'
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

    await (wrapper.vm as any).selectModel('new-api', 'claude-opus-4-7')
    await flushPromises()

    expect((wrapper.vm as any).showReasoningEffort).toBe(true)
    expect((wrapper.vm as any).showReasoningVisibility).toBe(true)
    expect((wrapper.vm as any).localSettings.reasoningEffort).toBe('max')
    expect((wrapper.vm as any).localSettings.reasoningVisibility).toBe('summarized')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.max')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningVisibility.label')
    expect(wrapper.text()).toContain(
      'settings.model.modelConfig.reasoningVisibility.options.summarized'
    )
  })

  it('shows zenmux anthropic adaptive reasoning controls when backend reasoning is enabled', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      preferredModel: { providerId: 'zenmux', modelId: 'anthropic/claude-opus-4-7' },
      defaultModel: { providerId: 'zenmux', modelId: 'anthropic/claude-opus-4-7' },
      capabilityProviderId: 'anthropic',
      extraModelGroups: [
        {
          providerId: 'zenmux',
          providerName: 'ZenMux',
          apiType: 'openai',
          models: [{ id: 'anthropic/claude-opus-4-7', name: 'Claude Opus 4.7' }]
        }
      ],
      modelConfig: {
        reasoning: true,
        reasoningEffort: 'max',
        reasoningVisibility: 'summarized'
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

    await (wrapper.vm as any).selectModel('zenmux', 'anthropic/claude-opus-4-7')
    await flushPromises()

    expect((wrapper.vm as any).capabilityProviderId).toBe('anthropic')
    expect((wrapper.vm as any).showReasoningEffort).toBe(true)
    expect((wrapper.vm as any).showReasoningVisibility).toBe(true)
    expect((wrapper.vm as any).localSettings.reasoningEffort).toBe('max')
    expect((wrapper.vm as any).localSettings.reasoningVisibility).toBe('summarized')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningVisibility.label')
  })

  it('keeps reasoning visibility controls visible for legacy sessions without persisted visibility', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      preferredModel: { providerId: 'anthropic', modelId: 'claude-opus-4-7' },
      defaultModel: { providerId: 'anthropic', modelId: 'claude-opus-4-7' },
      extraModelGroups: [
        {
          providerId: 'anthropic',
          providerName: 'Anthropic',
          models: [{ id: 'claude-opus-4-7', name: 'Claude Opus 4.7' }]
        }
      ],
      modelConfig: {
        reasoning: true,
        reasoningEffort: 'max'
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

    await (wrapper.vm as any).selectModel('anthropic', 'claude-opus-4-7')
    await flushPromises()

    ;(wrapper.vm as any).localSettings.reasoningVisibility = undefined
    await (wrapper.vm as any).$nextTick()

    expect((wrapper.vm as any).showReasoningVisibility).toBe(true)
    expect((wrapper.vm as any).reasoningVisibilityOptions[0]?.value).toBe('omitted')
  })

  it('keeps showing loading until settings finish loading for the current model selection', async () => {
    const { wrapper, sessionStore, agentSessionPresenter } = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4'
    })
    const pendingSettings = createDeferred<TestGenerationSettings>()
    const nextSettings: TestGenerationSettings = {
      systemPrompt: 'Anthropic prompt',
      temperature: 0.3,
      contextLength: 32000,
      maxTokens: 2048,
      thinkingBudget: 256,
      reasoningEffort: 'low',
      verbosity: 'high'
    }

    sessionStore.setSessionModel.mockImplementation(async () => {
      if (sessionStore.activeSession) {
        sessionStore.activeSession.providerId = 'anthropic'
        sessionStore.activeSession.modelId = 'claude-3-5-sonnet'
      }
    })
    agentSessionPresenter.getSessionGenerationSettings.mockClear()
    agentSessionPresenter.getSessionGenerationSettings.mockImplementation(
      () => pendingSettings.promise
    )

    await (wrapper.vm as any).selectModel('anthropic', 'claude-3-5-sonnet')
    await flushPromises()

    expect(wrapper.text()).toContain('common.loading')
    expect(wrapper.text()).not.toContain('chat.advancedSettings.temperature')
    expect((wrapper.vm as any).showSystemPromptSection).toBe(false)
    expect((wrapper.vm as any).selectedSystemPromptId).toBe('empty')
    expect(wrapper.find('.mcp-indicator-stub').attributes('data-show-system-prompt-section')).toBe(
      'false'
    )

    pendingSettings.resolve(nextSettings)
    await flushPromises()

    expect(wrapper.text()).not.toContain('common.loading')
    expect((wrapper.vm as any).localSettings).toEqual(nextSettings)
    expect((wrapper.vm as any).showSystemPromptSection).toBe(true)
    expect((wrapper.vm as any).selectedSystemPromptId).toBe('__custom__')
  })

  it('keeps non-grok-3-mini xAI models on the full reasoning effort scale', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      preferredModel: { providerId: 'xai', modelId: 'grok-4' },
      defaultModel: { providerId: 'xai', modelId: 'grok-4' },
      extraModelGroups: [
        {
          providerId: 'xai',
          providerName: 'xAI',
          models: [{ id: 'grok-4', name: 'Grok 4' }]
        }
      ],
      reasoningEffortDefault: 'minimal',
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true,
        mode: 'effort',
        effort: 'minimal',
        effortOptions: ['minimal', 'low', 'medium', 'high'],
        verbosity: 'medium',
        verbosityOptions: ['low', 'medium', 'high']
      }
    })

    await (wrapper.vm as any).selectModel('xai', 'grok-4')
    await flushPromises()

    expect((wrapper.vm as any).localSettings.reasoningEffort).toBe('minimal')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.minimal')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.medium')
  })

  it('keeps grok-3-mini models on binary reasoning effort options', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      preferredModel: { providerId: 'xai', modelId: 'grok-3-mini-fast-beta' },
      defaultModel: { providerId: 'xai', modelId: 'grok-3-mini-fast-beta' },
      extraModelGroups: [
        {
          providerId: 'xai',
          providerName: 'xAI',
          models: [{ id: 'grok-3-mini-fast-beta', name: 'Grok 3 Mini Fast Beta' }]
        }
      ],
      reasoningEffortDefault: 'minimal',
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true,
        mode: 'effort',
        effort: 'low',
        effortOptions: ['low', 'high'],
        verbosity: 'medium',
        verbosityOptions: ['low', 'medium', 'high']
      }
    })

    await (wrapper.vm as any).selectModel('xai', 'grok-3-mini-fast-beta')
    await flushPromises()

    expect((wrapper.vm as any).localSettings.reasoningEffort).toBe('low')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.low')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.high')
    expect(wrapper.text()).not.toContain(
      'settings.model.modelConfig.reasoningEffort.options.minimal'
    )
    expect(wrapper.text()).not.toContain(
      'settings.model.modelConfig.reasoningEffort.options.medium'
    )
  })

  it('keeps none as the default effort and renders extended portrait options', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      preferredModel: { providerId: 'openai', modelId: 'gpt-5.2' },
      defaultModel: { providerId: 'openai', modelId: 'gpt-5.2' },
      reasoningEffortDefault: 'none',
      reasoningPortrait: {
        supported: true,
        defaultEnabled: false,
        mode: 'effort',
        effort: 'none',
        effortOptions: ['none', 'low', 'medium', 'high', 'xhigh'],
        verbosity: 'medium',
        verbosityOptions: ['low', 'medium', 'high']
      }
    })

    await (wrapper.vm as any).selectModel('openai', 'gpt-5.2')
    await flushPromises()

    expect((wrapper.vm as any).localSettings.reasoningEffort).toBe('none')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.none')
    expect(wrapper.text()).toContain('settings.model.modelConfig.reasoningEffort.options.xhigh')
  })

  it('shows Use default while effort is unset and checks none only after explicit selection', async () => {
    const { wrapper, draftStore } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      preferredModel: {
        providerId: 'uncensoredlabs',
        modelId: 'deepseek-v4.1-flash-abliterated-fast'
      },
      defaultModel: {
        providerId: 'uncensoredlabs',
        modelId: 'deepseek-v4.1-flash-abliterated-fast'
      },
      extraModelGroups: [
        {
          providerId: 'uncensoredlabs',
          providerName: 'UncensoredLabs',
          apiType: 'openai-completions',
          models: [
            {
              id: 'deepseek-v4.1-flash-abliterated-fast',
              name: 'DeepSeek V4.1 Flash 1017 Fast Abliterated'
            }
          ]
        }
      ],
      modelConfig: {
        reasoning: true,
        reasoningEffort: undefined
      },
      reasoningEffortDefault: undefined,
      reasoningPortrait: {
        supported: true,
        mode: 'effort',
        effortOptions: ['none', 'low', 'high', 'max']
      }
    })

    const vm = wrapper.vm as any
    expect(vm.localSettings.reasoningEffort).toBeUndefined()
    expect(vm.effectiveReasoningEffortValue).toBe('__default')
    expect(vm.reasoningEffortDisplayLabel).toBe('chat.advancedSettings.useDefault')
    expect(wrapper.get('[data-testid="orchestration-control"]').text()).toContain(
      'chat.advancedSettings.useDefault'
    )
    expect(
      wrapper
        .findAll('[data-reasoning-effort]')
        .map((node) => node.attributes('data-reasoning-effort'))
    ).toEqual(['__default', 'none', 'low', 'high', 'max'])
    expect(
      wrapper.get('[data-reasoning-effort="__default"]').find('[data-icon="lucide:check"]').exists()
    ).toBe(true)
    expect(
      wrapper.get('[data-reasoning-effort="none"]').find('[data-icon="lucide:check"]').exists()
    ).toBe(false)

    await wrapper.get('[data-reasoning-effort="none"]').trigger('click')
    await flushPromises()
    expect(vm.localSettings.reasoningEffort).toBe('none')
    expect(vm.effectiveReasoningEffortValue).toBe('none')
    expect(vm.reasoningEffortDisplayLabel).toBe(
      'settings.model.modelConfig.reasoningEffort.options.none'
    )
    expect(
      wrapper.get('[data-reasoning-effort="none"]').find('[data-icon="lucide:check"]').exists()
    ).toBe(true)
    expect(
      wrapper.get('[data-reasoning-effort="__default"]').find('[data-icon="lucide:check"]').exists()
    ).toBe(false)
    await vi.waitFor(() =>
      expect(draftStore.updateGenerationSettings).toHaveBeenCalledWith({
        reasoningEffort: 'none'
      })
    )

    await wrapper.get('[data-reasoning-effort="__default"]').trigger('click')
    await flushPromises()
    expect(vm.localSettings.reasoningEffort).toBeUndefined()
    expect(vm.effectiveReasoningEffortValue).toBe('__default')
    expect(vm.reasoningEffortDisplayLabel).toBe('chat.advancedSettings.useDefault')
    await vi.waitFor(() =>
      expect(draftStore.updateGenerationSettings).toHaveBeenLastCalledWith({
        reasoningEffort: undefined
      })
    )
    wrapper.unmount()
  })

  it('keeps Use default checked across reload when a model-level effort is saved and cleared', async () => {
    const { wrapper, draftStore } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      preferredModel: {
        providerId: 'uncensoredlabs',
        modelId: 'deepseek-v4.1-flash-abliterated-fast'
      },
      defaultModel: {
        providerId: 'uncensoredlabs',
        modelId: 'deepseek-v4.1-flash-abliterated-fast'
      },
      extraModelGroups: [
        {
          providerId: 'uncensoredlabs',
          providerName: 'UncensoredLabs',
          apiType: 'openai-completions',
          models: [
            {
              id: 'deepseek-v4.1-flash-abliterated-fast',
              name: 'DeepSeek V4.1 Flash 1017 Fast Abliterated'
            }
          ]
        }
      ],
      modelConfig: {
        reasoning: true,
        reasoningEffort: 'high'
      },
      reasoningEffortDefault: undefined,
      reasoningPortrait: {
        supported: true,
        mode: 'effort',
        effortOptions: ['none', 'low', 'high', 'max']
      }
    })

    const vm = wrapper.vm as any
    expect(vm.localSettings.reasoningEffort).toBe('high')
    expect(vm.effectiveReasoningEffortValue).toBe('high')
    expect(
      wrapper.get('[data-reasoning-effort="high"]').find('[data-icon="lucide:check"]').exists()
    ).toBe(true)

    await wrapper.get('[data-reasoning-effort="none"]').trigger('click')
    await flushPromises()
    expect(vm.effectiveReasoningEffortValue).toBe('none')

    await wrapper.get('[data-reasoning-effort="__default"]').trigger('click')
    await flushPromises()
    expect(vm.localSettings.reasoningEffort).toBeUndefined()
    expect(vm.effectiveReasoningEffortValue).toBe('__default')
    expect(
      wrapper.get('[data-reasoning-effort="__default"]').find('[data-icon="lucide:check"]').exists()
    ).toBe(true)
    expect(
      wrapper.get('[data-reasoning-effort="high"]').find('[data-icon="lucide:check"]').exists()
    ).toBe(false)
    await vi.waitFor(() =>
      expect(draftStore.updateGenerationSettings).toHaveBeenLastCalledWith({
        reasoningEffort: undefined
      })
    )

    // Re-syncing draft settings with the explicit clear must not snap back to model-level High.
    await vm.runSyncGenerationSettings()
    await flushPromises()
    expect(vm.localSettings.reasoningEffort).toBeUndefined()
    expect(vm.effectiveReasoningEffortValue).toBe('__default')
    expect(
      wrapper.get('[data-reasoning-effort="__default"]').find('[data-icon="lucide:check"]').exists()
    ).toBe(true)
    wrapper.unmount()
  })

  it('uses unified defaults for draft model settings', async () => {
    const { wrapper } = await setup({ agentId: 'deepchat', hasActiveSession: false })

    expect((wrapper.vm as any).localSettings.temperature).toBe(0.7)
    expect((wrapper.vm as any).localSettings.contextLength).toBe(16000)
    expect((wrapper.vm as any).localSettings.maxTokens).toBe(4096)
    expect((wrapper.vm as any).localSettings.thinkingBudget).toBe(512)
  })

  it.each([{ providerId: 'openai', providerName: 'OpenAI', apiType: 'openai' }])(
    'uses the dedicated image settings panel for gpt-image-2 on $providerId',
    async (provider) => {
      const { wrapper } = await setup({
        mediaSettings: { image: true, video: false },
        agentId: 'deepchat',
        hasActiveSession: false,
        preferredModel: { providerId: provider.providerId, modelId: 'gpt-image-2' },
        defaultModel: { providerId: provider.providerId, modelId: 'gpt-image-2' },
        extraModelGroups: [
          {
            providerId: provider.providerId,
            providerName: provider.providerName,
            apiType: provider.apiType,
            models: [{ id: 'gpt-image-2', name: 'GPT Image 2', type: 'imageGeneration' }]
          }
        ],
        modelConfig: {
          imageGeneration: {
            size: '1024x1024',
            quality: 'high'
          }
        }
      })

      await (wrapper.vm as any).selectModel(provider.providerId, 'gpt-image-2')
      await flushPromises()

      expect((wrapper.vm as any).showOpenAIImageGenerationSettings).toBe(true)
      expect(wrapper.text()).toContain('settings.model.modelConfig.imageGeneration.size.label')
      expect(wrapper.text()).toContain('settings.model.modelConfig.timeout.label')
      expect(wrapper.text()).not.toContain('chat.advancedSettings.contextLength')
      expect(wrapper.text()).not.toContain('chat.advancedSettings.maxTokens')
      expect(wrapper.text()).not.toContain('chat.advancedSettings.temperature')
      expect(wrapper.text()).not.toContain('settings.model.modelConfig.interleavedThinking.label')
      expect(findNumericInput(wrapper, 'timeout').exists()).toBe(true)
      expect(findNumericInput(wrapper, 'contextLength').exists()).toBe(false)
      expect((wrapper.vm as any).localSettings.imageGeneration).toEqual({
        size: '1024x1024',
        quality: 'high'
      })
    }
  )

  it('uses the image settings panel for gpt-image-2 on OpenAI-compatible providers', async () => {
    const { wrapper, modelClient } = await setup({
      mediaSettings: { image: true, video: false },
      agentId: 'deepchat',
      hasActiveSession: false,
      preferredModel: { providerId: 'aihubmix', modelId: 'gpt-image-2' },
      defaultModel: { providerId: 'aihubmix', modelId: 'gpt-image-2' },
      extraModelGroups: [
        {
          providerId: 'aihubmix',
          providerName: 'AIHubMix',
          apiType: 'openai-compatible',
          models: [{ id: 'gpt-image-2', name: 'GPT Image 2' }]
        }
      ],
      modelConfig: {
        apiEndpoint: 'image',
        imageGeneration: {
          size: '1024x1024'
        }
      }
    })

    await (wrapper.vm as any).selectModel('aihubmix', 'gpt-image-2')
    await flushPromises()

    expect(modelClient.getModelConfig).toHaveBeenCalledWith('gpt-image-2', 'aihubmix')
    expect((wrapper.vm as any).showOpenAIImageGenerationSettings).toBe(true)
    expect(wrapper.text()).toContain('settings.model.modelConfig.imageGeneration.size.label')
    expect(wrapper.text()).not.toContain('chat.advancedSettings.contextLength')
  })

  it('keeps ordinary OpenAI chat models on the generic chat settings panel', async () => {
    const { wrapper } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      preferredModel: { providerId: 'openai', modelId: 'gpt-5' },
      defaultModel: { providerId: 'openai', modelId: 'gpt-5' },
      extraModelGroups: [
        {
          providerId: 'openai',
          providerName: 'OpenAI',
          apiType: 'openai',
          models: [{ id: 'gpt-5', name: 'GPT-5' }]
        }
      ],
      modelConfig: {
        imageGeneration: {
          size: '1024x1024'
        }
      }
    })

    await (wrapper.vm as any).selectModel('openai', 'gpt-5')
    await flushPromises()

    expect((wrapper.vm as any).showOpenAIImageGenerationSettings).toBe(false)
    expect(wrapper.text()).not.toContain('settings.model.modelConfig.imageGeneration.size.label')
    expect(wrapper.text()).toContain('chat.advancedSettings.contextLength')
    expect(wrapper.text()).toContain('chat.advancedSettings.maxTokens')
    expect(findNumericInput(wrapper, 'contextLength').exists()).toBe(true)
  })

  it('uses the derived default maxTokens value from model config', async () => {
    const { wrapper } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      modelConfig: {
        contextLength: 128000,
        maxTokens: 32000
      }
    })

    expect((wrapper.vm as any).localSettings.contextLength).toBe(128000)
    expect((wrapper.vm as any).localSettings.maxTokens).toBe(32000)
  })

  it('awaits async model config values for draft model settings', async () => {
    const { wrapper } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      modelConfig: {
        temperature: 1,
        contextLength: 8192,
        maxTokens: 2048,
        thinkingBudget: 512,
        reasoningEffort: 'medium',
        verbosity: 'medium'
      }
    })

    expect((wrapper.vm as any).localSettings.temperature).toBe(1)
    expect((wrapper.vm as any).localSettings.contextLength).toBe(8192)
    expect((wrapper.vm as any).localSettings.maxTokens).toBe(2048)
  })

  it('preserves user-entered maxTokens values above the default cap', async () => {
    const { wrapper, draftStore } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      modelConfig: {
        contextLength: 128000,
        maxTokens: 32000
      }
    })
    await (wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    await commitNumericInput(wrapper, 'maxTokens', '64000')

    expect((wrapper.vm as any).localSettings.maxTokens).toBe(64000)
    expect(draftStore.maxTokens).toBe(64000)
  })

  it('hides temperature controls when the selected model disables temperature', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      preferredModel: { providerId: 'anthropic', modelId: 'claude-opus-4-7' },
      defaultModel: { providerId: 'anthropic', modelId: 'claude-opus-4-7' },
      extraModelGroups: [
        {
          providerId: 'anthropic',
          providerName: 'Anthropic',
          models: [{ id: 'claude-opus-4-7', name: 'Claude Opus 4.7' }]
        }
      ],
      temperatureCapability: false,
      reasoningPortrait: {
        supported: true,
        defaultEnabled: false,
        mode: 'effort',
        effort: 'high',
        effortOptions: ['low', 'medium', 'high', 'xhigh', 'max'],
        visibility: 'omitted'
      }
    })

    await (wrapper.vm as any).selectModel('anthropic', 'claude-opus-4-7')
    await flushPromises()

    expect(wrapper.text()).not.toContain('chat.advancedSettings.temperature')
    expect(wrapper.text()).not.toContain('chat.advancedSettings.topP')
    expect((wrapper.vm as any).localSettings.temperature).toBe(0.7)
  })

  it('hides sampling controls for new-api anthropic routes when temperature is disabled', async () => {
    const { wrapper } = await setup({
      hasActiveSession: false,
      preferredModel: { providerId: 'new-api', modelId: 'claude-opus-4-8' },
      defaultModel: { providerId: 'new-api', modelId: 'claude-opus-4-8' },
      capabilityProviderId: 'anthropic',
      extraModelGroups: [
        {
          providerId: 'new-api',
          providerName: 'New API',
          apiType: 'new-api',
          models: [
            {
              id: 'claude-opus-4-8',
              name: 'Claude Opus 4.8',
              endpointType: 'anthropic',
              supportedEndpointTypes: ['openai-response', 'anthropic']
            }
          ]
        }
      ],
      modelConfig: {
        endpointType: 'anthropic'
      },
      temperatureCapability: false,
      reasoningPortrait: {
        supported: true,
        defaultEnabled: false,
        mode: 'effort',
        effort: 'high',
        effortOptions: ['low', 'medium', 'high', 'xhigh', 'max'],
        visibility: 'omitted'
      }
    })

    await (wrapper.vm as any).selectModel('new-api', 'claude-opus-4-8')
    await flushPromises()

    expect((wrapper.vm as any).capabilityProviderId).toBe('anthropic')
    expect(wrapper.text()).not.toContain('chat.advancedSettings.temperature')
    expect(wrapper.text()).not.toContain('chat.advancedSettings.topP')
  })

  it('does not expose the removed interleaved thinking toggle', async () => {
    const { wrapper } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true,
        interleaved: true,
        mode: 'effort',
        effort: 'medium',
        effortOptions: ['minimal', 'low', 'medium', 'high'],
        verbosity: 'medium',
        verbosityOptions: ['low', 'medium', 'high']
      }
    })

    await (wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    expect(findInterleavedThinkingToggle(wrapper).exists()).toBe(false)
    expect(wrapper.text()).not.toContain('chat.advancedSettings.forceInterleavedThinkingCompat')
    expect((wrapper.vm as any).localSettings.forceInterleavedThinkingCompat).toBeUndefined()
  })

  it('locks fixed sampling policy in chat advanced settings and keeps policy values', async () => {
    const { wrapper } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      extraModelGroups: [
        {
          providerId: 'moonshot',
          providerName: 'Moonshot',
          models: [{ id: 'moonshotai/kimi-k2.6', name: 'Kimi K2.6' }]
        }
      ],
      modelConfig: {
        temperature: 0.6,
        topP: 0.4,
        reasoning: true
      },
      requestPolicy: {
        temperature: { mode: 'fixed', value: 1 },
        topP: { mode: 'fixed', value: 0.8 },
        reasoning: { mode: 'fixed', value: true }
      },
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true,
        mode: 'budget',
        budget: { min: 0, max: 32768, default: 8192 }
      }
    })

    await (wrapper.vm as any).selectModel('moonshot', 'moonshotai/kimi-k2.6')
    await flushPromises()

    expect((wrapper.vm as any).localSettings.temperature).toBe(1)
    expect((wrapper.vm as any).localSettings.topP).toBe(0.8)
    expect((wrapper.vm as any).isTemperatureFixed).toBe(true)
    expect((wrapper.vm as any).isTopPFixed).toBe(true)
    expect(wrapper.text()).toContain('settings.model.temperatureFixedByPolicy')
    expect(findNumericButton(wrapper, 'temperature', 'increment').attributes('disabled')).toBe('')
    expect(findNumericInput(wrapper, 'temperature').attributes('disabled')).toBe('')
    expect(findNumericInput(wrapper, 'topP').attributes('disabled')).toBe('')

    await findNumericButton(wrapper, 'temperature', 'increment').trigger('click')
    expect((wrapper.vm as any).localSettings.temperature).toBe(1)
  })

  it('hides K3 sampling controls and uses the catalog effort default', async () => {
    const { wrapper, modelClient } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      preferredModel: { providerId: 'new-api', modelId: 'kimi-k3' },
      defaultModel: { providerId: 'new-api', modelId: 'kimi-k3' },
      capabilityProviderId: 'moonshot',
      temperatureCapability: false,
      requestPolicy: {
        temperature: { mode: 'omit' },
        topP: { mode: 'omit' },
        reasoning: { mode: 'fixed', value: true }
      },
      extraModelGroups: [
        {
          providerId: 'new-api',
          providerName: 'New API',
          apiType: 'new-api',
          models: [{ id: 'kimi-k3', name: 'Kimi K3' }]
        }
      ],
      modelConfig: {
        reasoning: false,
        reasoningEffort: undefined,
        temperature: 0.6
      },
      reasoningEffortDefault: 'max',
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true,
        mode: 'effort',
        effort: 'max',
        effortOptions: ['low', 'high', 'max']
      }
    })

    await (wrapper.vm as any).selectModel('new-api', 'kimi-k3')
    await flushPromises()

    expect((wrapper.vm as any).showTemperatureControl).toBe(false)
    expect((wrapper.vm as any).showTopPControl).toBe(false)
    expect((wrapper.vm as any).localSettings.temperature).toBe(0.6)
    expect((wrapper.vm as any).localSettings.reasoningEffort).toBe('max')
    const localSettings = (wrapper.vm as any).localSettings
    localSettings.reasoningEffort = 'medium'
    await flushPromises()
    expect((wrapper.vm as any).effectiveReasoningEffortValue).toBe('max')
    expect((wrapper.vm as any).localSettings.reasoningEffort).toBe('medium')
    expect(wrapper.text()).not.toContain('chat.advancedSettings.temperature')
    expect(wrapper.text()).not.toContain('chat.advancedSettings.topP')
    expect(wrapper.text()).not.toContain(
      'settings.model.modelConfig.reasoningEffort.options.medium'
    )
    expect(modelClient.getCapabilities).toHaveBeenCalledTimes(1)
  })

  it('hides direct Aihubmix K3 controls when temperature capability is unknown', async () => {
    const { wrapper } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      preferredModel: { providerId: 'aihubmix', modelId: 'kimi-k3' },
      defaultModel: { providerId: 'aihubmix', modelId: 'kimi-k3' },
      capabilityProviderId: 'aihubmix',
      temperatureCapability: undefined,
      requestPolicy: {
        temperature: { mode: 'omit' },
        topP: { mode: 'omit' },
        reasoning: { mode: 'fixed', value: true }
      },
      extraModelGroups: [
        {
          providerId: 'aihubmix',
          providerName: 'Aihubmix',
          models: [{ id: 'kimi-k3', name: 'Kimi K3' }]
        }
      ],
      modelConfig: {
        reasoning: false,
        temperature: 0.6
      }
    })

    await (wrapper.vm as any).selectModel('aihubmix', 'kimi-k3')
    await flushPromises()

    expect((wrapper.vm as any).temperatureControl).toEqual({ mode: 'hidden' })
    expect((wrapper.vm as any).showTemperatureControl).toBe(false)
    expect((wrapper.vm as any).localSettings.temperature).toBe(0.6)
    expect(wrapper.text()).not.toContain('chat.advancedSettings.temperature')
  })

  it('silently hides generation controls when capability loading fails', async () => {
    const { wrapper } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      preferredModel: { providerId: 'openai', modelId: 'gpt-4' },
      defaultModel: { providerId: 'openai', modelId: 'gpt-4' },
      capabilityRequestError: new Error('ipc unavailable')
    })

    await (wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    expect((wrapper.vm as any).temperatureControl).toEqual({ mode: 'hidden' })
    expect((wrapper.vm as any).topPControl).toEqual({ mode: 'hidden' })
    expect((wrapper.vm as any).showTemperatureControl).toBe(false)
    expect((wrapper.vm as any).showTopPControl).toBe(false)
    expect(wrapper.find('[data-testid="generation-parameter-loading"]').exists()).toBe(false)
    expect(wrapper.text()).not.toContain('chat.advancedSettings.temperature')
    expect(wrapper.text()).not.toContain('chat.advancedSettings.topP')
  })

  it('ignores existing draft generation overrides when loading draft model defaults', async () => {
    const { wrapper, draftStore } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      draftGenerationSettings: {
        temperature: 1.9,
        contextLength: 64000,
        maxTokens: 8192,
        thinkingBudget: 2048
      }
    })

    expect(draftStore.temperature).toBe(1.9)
    expect(draftStore.contextLength).toBe(64000)
    expect((wrapper.vm as any).localSettings.temperature).toBe(0.7)
    expect((wrapper.vm as any).localSettings.contextLength).toBe(16000)
    expect((wrapper.vm as any).localSettings.maxTokens).toBe(4096)
    expect((wrapper.vm as any).localSettings.thinkingBudget).toBe(512)
  })

  it('falls back to model defaults when the active session has no saved generation settings', async () => {
    const { wrapper, agentSessionPresenter } = await setup({
      agentId: 'deepchat',
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4',
      sessionSettings: null
    })

    expect(agentSessionPresenter.getSessionGenerationSettings).toHaveBeenCalledWith('s1')
    expect((wrapper.vm as any).localSettings).toEqual({
      systemPrompt: 'Default prompt',
      temperature: 0.7,
      contextLength: 16000,
      maxTokens: 4096,
      timeout: 600000,
      thinkingBudget: 512,
      reasoningEffort: 'medium',
      verbosity: 'medium'
    })
  })

  it('steps numeric settings with buttons and blocks invalid relation commits', async () => {
    const { wrapper } = await setup({ agentId: 'deepchat', hasActiveSession: false })
    await (wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    await findNumericButton(wrapper, 'temperature', 'increment').trigger('click')
    expect((wrapper.vm as any).localSettings.temperature).toBe(0.8)

    await findNumericButton(wrapper, 'contextLength', 'decrement').trigger('click')
    expect((wrapper.vm as any).localSettings.contextLength).toBe(14976)

    await findNumericButton(wrapper, 'thinkingBudget', 'increment').trigger('click')
    expect((wrapper.vm as any).localSettings.thinkingBudget).toBe(640)

    await commitNumericInput(wrapper, 'contextLength', '2048')
    expect((wrapper.vm as any).localSettings.contextLength).toBe(14976)
    expect((wrapper.vm as any).localSettings.maxTokens).toBe(4096)
    expect((findNumericInput(wrapper, 'contextLength').element as HTMLInputElement).value).toBe(
      '2048'
    )
    expect(wrapper.text()).toContain(
      'chat.advancedSettings.validation.contextLengthAtLeastMaxTokens'
    )

    await commitNumericInput(wrapper, 'maxTokens', '2048')
    expect((wrapper.vm as any).localSettings.maxTokens).toBe(2048)

    await commitNumericInput(wrapper, 'contextLength', '2048')
    expect((wrapper.vm as any).localSettings.contextLength).toBe(2048)
  })

  it('keeps invalid numeric drafts visible and only commits valid values', async () => {
    const { wrapper, draftStore } = await setup({ agentId: 'deepchat', hasActiveSession: false })
    await (wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    const temperatureInput = findNumericInput(wrapper, 'temperature')
    await temperatureInput.trigger('focus')
    await temperatureInput.setValue('-3.2')

    expect((wrapper.vm as any).localSettings.temperature).toBe(0.7)
    expect((temperatureInput.element as HTMLInputElement).value).toBe('-3.2')

    await temperatureInput.trigger('blur')
    expect((wrapper.vm as any).localSettings.temperature).toBe(-3.2)
    expect(draftStore.temperature).toBe(-3.2)

    await commitNumericInput(wrapper, 'contextLength', '100.5')
    await commitNumericInput(wrapper, 'maxTokens', '999999')

    expect((wrapper.vm as any).localSettings.contextLength).toBe(16000)
    expect((wrapper.vm as any).localSettings.maxTokens).toBe(4096)
    expect((findNumericInput(wrapper, 'contextLength').element as HTMLInputElement).value).toBe(
      '100.5'
    )
    expect((findNumericInput(wrapper, 'maxTokens').element as HTMLInputElement).value).toBe(
      '999999'
    )
    expect(wrapper.text()).toContain('chat.advancedSettings.validation.nonNegativeInteger')
    expect(wrapper.text()).toContain(
      'chat.advancedSettings.validation.maxTokensWithinContextLength'
    )
    expect(draftStore.contextLength).toBeUndefined()
    expect(draftStore.maxTokens).toBeUndefined()
  })

  it('treats negative thinking budget sentinels as switch-off state', async () => {
    const { wrapper, modelClient } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      reasoningPortrait: {
        supported: true,
        defaultEnabled: true,
        mode: 'budget',
        budget: { min: 0, max: 8192, default: -1, auto: -1 },
        verbosity: 'medium',
        verbosityOptions: ['low', 'medium', 'high']
      }
    })
    modelClient.getModelConfig.mockReturnValue({
      temperature: 0.7,
      contextLength: 16000,
      maxTokens: 4096,
      thinkingBudget: -1,
      verbosity: 'medium'
    })

    await (wrapper.vm as any).selectModel('anthropic', 'claude-3-5-sonnet')
    await flushPromises()

    expect(findThinkingBudgetToggle(wrapper).attributes('data-model-value')).toBe('false')
    expect(findNumericInput(wrapper, 'thinkingBudget').exists()).toBe(false)
    expect(wrapper.text()).toContain('common.disabled')

    await findThinkingBudgetToggle(wrapper).trigger('click')
    expect(findThinkingBudgetToggle(wrapper).attributes('data-model-value')).toBe('true')
    expect((wrapper.vm as any).localSettings.thinkingBudget).toBe(0)

    await findThinkingBudgetToggle(wrapper).trigger('click')
    expect(findThinkingBudgetToggle(wrapper).attributes('data-model-value')).toBe('false')
    expect((wrapper.vm as any).localSettings.thinkingBudget).toBeUndefined()
  })

  it('prefers preferredModel over defaultModel for draft selection', async () => {
    const { wrapper, draftStore } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      defaultModel: { providerId: 'openai', modelId: 'gpt-4' },
      preferredModel: { providerId: 'anthropic', modelId: 'claude-3-5-sonnet' }
    })

    expect(draftStore.providerId).toBe('anthropic')
    expect(draftStore.modelId).toBe('claude-3-5-sonnet')
    expect((wrapper.vm as any).displayModelText).toBe('claude-3-5-sonnet')
  })

  it('coalesces generation settings syncs triggered in the same tick', async () => {
    const { sessionStore, agentSessionPresenter } = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4'
    })
    await flushPromises()
    agentSessionPresenter.getSessionGenerationSettings.mockClear()

    if (sessionStore.activeSession) {
      sessionStore.activeSession.providerId = 'anthropic'
      sessionStore.activeSession.modelId = 'claude-3-5-sonnet'
    }
    await flushPromises()

    expect(agentSessionPresenter.getSessionGenerationSettings).toHaveBeenCalledTimes(1)
  })
  it('debounces generation setting persistence to a single session update', async () => {
    vi.useFakeTimers()

    const { wrapper, agentSessionPresenter } = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4'
    })
    await (wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    await commitNumericInput(wrapper, 'temperature', '0.9')
    await commitNumericInput(wrapper, 'temperature', '1.1')
    await commitNumericInput(wrapper, 'temperature', '1.2')

    vi.advanceTimersByTime(299)
    await flushPromises()
    expect(agentSessionPresenter.updateSessionGenerationSettings).not.toHaveBeenCalled()

    vi.advanceTimersByTime(1)
    await flushPromises()

    expect(agentSessionPresenter.updateSessionGenerationSettings).toHaveBeenCalledTimes(1)
    expect(agentSessionPresenter.updateSessionGenerationSettings).toHaveBeenCalledWith(
      's1',
      expect.objectContaining({ temperature: 1.2 })
    )

    vi.runOnlyPendingTimers()
    vi.useRealTimers()
  })

  it('refreshes occupancy after a context-window setting is persisted', async () => {
    vi.useFakeTimers()

    const { wrapper, sessionStore } = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4'
    })
    await commitNumericInput(wrapper, 'contextLength', '20000')
    vi.advanceTimersByTime(300)
    await flushPromises()

    expect(sessionStore.synchronizeContextOccupancy).toHaveBeenCalledWith('s1')

    vi.runOnlyPendingTimers()
    vi.useRealTimers()
  })

  it('turns thinking budget off with the switch and clears the persisted field', async () => {
    vi.useFakeTimers()

    const { wrapper, agentSessionPresenter } = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4'
    })
    await (wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    await findThinkingBudgetToggle(wrapper).trigger('click')
    expect((wrapper.vm as any).localSettings.thinkingBudget).toBeUndefined()

    vi.advanceTimersByTime(300)
    await flushPromises()

    expect(agentSessionPresenter.updateSessionGenerationSettings).toHaveBeenCalledWith(
      's1',
      expect.objectContaining({ thinkingBudget: undefined })
    )

    vi.runOnlyPendingTimers()
    vi.useRealTimers()
  })

  it('keeps invalid drafts and field errors when an older session response returns later', async () => {
    vi.useFakeTimers()

    const firstResponse = createDeferred<TestGenerationSettings>()

    const { wrapper, agentSessionPresenter } = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4'
    })

    agentSessionPresenter.updateSessionGenerationSettings.mockImplementation(
      () => firstResponse.promise
    )

    await (wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    await commitNumericInput(wrapper, 'temperature', '1.1')
    vi.advanceTimersByTime(300)
    await flushPromises()

    await commitNumericInput(wrapper, 'contextLength', '100.5')

    firstResponse.resolve({
      systemPrompt: 'Default prompt',
      temperature: 1.1,
      contextLength: 16000,
      maxTokens: 4096,
      thinkingBudget: 512,
      reasoningEffort: 'medium',
      verbosity: 'medium'
    })
    await flushPromises()

    expect((wrapper.vm as any).localSettings.temperature).toBe(1.1)
    expect((wrapper.vm as any).localSettings.contextLength).toBe(16000)
    expect((findNumericInput(wrapper, 'contextLength').element as HTMLInputElement).value).toBe(
      '100.5'
    )
    expect(wrapper.text()).toContain('chat.advancedSettings.validation.nonNegativeInteger')

    vi.runOnlyPendingTimers()
    vi.useRealTimers()
  })

  it('keeps thinking budget off when an older session response returns later', async () => {
    vi.useFakeTimers()

    const firstResponse = createDeferred<TestGenerationSettings>()
    const secondResponse = createDeferred<TestGenerationSettings>()
    const responseQueue = [firstResponse.promise, secondResponse.promise]

    const { wrapper, agentSessionPresenter } = await setup({
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4'
    })

    agentSessionPresenter.updateSessionGenerationSettings.mockImplementation(
      () => responseQueue.shift() ?? Promise.reject(new Error('missing mocked response'))
    )

    await (wrapper.vm as any).selectModel('openai', 'gpt-4')
    await flushPromises()

    await findNumericButton(wrapper, 'thinkingBudget', 'increment').trigger('click')
    vi.advanceTimersByTime(300)
    await flushPromises()

    await findThinkingBudgetToggle(wrapper).trigger('click')

    firstResponse.resolve({
      systemPrompt: 'Default prompt',
      temperature: 0.7,
      contextLength: 16000,
      maxTokens: 4096,
      thinkingBudget: 640,
      reasoningEffort: 'medium',
      verbosity: 'medium'
    })
    await flushPromises()

    expect((wrapper.vm as any).localSettings.thinkingBudget).toBeUndefined()
    expect(findThinkingBudgetToggle(wrapper).attributes('data-model-value')).toBe('false')

    vi.advanceTimersByTime(300)
    await flushPromises()

    secondResponse.resolve({
      systemPrompt: 'Default prompt',
      temperature: 0.7,
      contextLength: 16000,
      maxTokens: 4096,
      reasoningEffort: 'medium',
      verbosity: 'medium'
    } as TestGenerationSettings)
    await flushPromises()

    expect((wrapper.vm as any).localSettings.thinkingBudget).toBeUndefined()
    expect(findThinkingBudgetToggle(wrapper).attributes('data-model-value')).toBe('false')

    vi.runOnlyPendingTimers()
    vi.useRealTimers()
  })

  it('switches active non-ACP session model via session store', async () => {
    const { wrapper, sessionStore } = await setup({
      agentId: 'deepchat',
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4'
    })

    await (wrapper.vm as any).selectModel('anthropic', 'claude-3-5-sonnet')

    expect(sessionStore.setSessionModel).toHaveBeenCalledWith(
      's1',
      'anthropic',
      'claude-3-5-sonnet'
    )
  })

  it('reloads active session generation settings after switching models', async () => {
    const { wrapper, sessionStore, agentSessionPresenter } = await setup({
      agentId: 'deepchat',
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4'
    })

    const nextSettings = {
      systemPrompt: 'Keep this prompt',
      temperature: 0.2,
      contextLength: 32000,
      maxTokens: 2048,
      thinkingBudget: 256,
      reasoningEffort: 'low' as const,
      verbosity: 'high' as const
    }

    sessionStore.setSessionModel.mockImplementation(async () => {
      if (sessionStore.activeSession) {
        sessionStore.activeSession.providerId = 'anthropic'
        sessionStore.activeSession.modelId = 'claude-3-5-sonnet'
      }
    })
    agentSessionPresenter.getSessionGenerationSettings.mockClear()
    agentSessionPresenter.getSessionGenerationSettings.mockResolvedValue(nextSettings)

    await (wrapper.vm as any).selectModel('anthropic', 'claude-3-5-sonnet')
    await flushPromises()

    expect(agentSessionPresenter.getSessionGenerationSettings).toHaveBeenCalledWith('s1')
    expect((wrapper.vm as any).localSettings).toEqual(nextSettings)
  })

  it('keeps advanced settings bound to the current model when switching is rejected', async () => {
    const { wrapper } = await setup({
      agentId: 'deepchat',
      hasActiveSession: true,
      activeProviderId: 'openai',
      activeModelId: 'gpt-4',
      setSessionModelError: new Error('Cannot switch model while session is generating.')
    })

    await (wrapper.vm as any).selectModel('anthropic', 'claude-3-5-sonnet')
    await flushPromises()

    expect((wrapper.vm as any).generationSettingsModelText).toContain('/ gpt-4')
  })

  it('updates draft model and preferred model when no active session', async () => {
    const { wrapper, sessionStore, draftStore, configService } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false
    })

    await (wrapper.vm as any).selectModel('anthropic', 'claude-3-5-sonnet')

    expect(sessionStore.setSessionModel).not.toHaveBeenCalled()
    expect(draftStore.providerId).toBe('anthropic')
    expect(draftStore.modelId).toBe('claude-3-5-sonnet')
    expect(configService.setSetting).toHaveBeenCalledWith('preferredModel', {
      providerId: 'anthropic',
      modelId: 'claude-3-5-sonnet'
    })
  })

  it('resets draft numeric overrides when switching models without an active session', async () => {
    const { wrapper, draftStore, modelClient } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false
    })
    modelClient.getModelConfig.mockImplementation((modelId: string, providerId: string) => {
      if (providerId === 'anthropic' && modelId === 'claude-3-5-sonnet') {
        return {
          temperature: 0.2,
          contextLength: 32000,
          maxTokens: 2048,
          thinkingBudget: 256,
          reasoningEffort: 'low',
          verbosity: 'high'
        }
      }
      return {
        temperature: 0.7,
        contextLength: 16000,
        maxTokens: 4096,
        thinkingBudget: 512,
        reasoningEffort: 'medium',
        verbosity: 'medium'
      }
    })
    ;(wrapper.vm as any).onTemperatureInput('1.5')
    ;(wrapper.vm as any).commitTemperatureInput()
    ;(wrapper.vm as any).onContextLengthInput('8192')
    ;(wrapper.vm as any).commitContextLengthInput()
    ;(wrapper.vm as any).onMaxTokensInput('1024')
    ;(wrapper.vm as any).commitMaxTokensInput()
    ;(wrapper.vm as any).onThinkingBudgetInput('1024')
    ;(wrapper.vm as any).commitThinkingBudgetInput()

    expect(draftStore.temperature).toBe(1.5)
    expect(draftStore.contextLength).toBe(8192)
    expect(draftStore.maxTokens).toBe(1024)
    expect(draftStore.thinkingBudget).toBe(1024)

    await (wrapper.vm as any).selectModel('anthropic', 'claude-3-5-sonnet')
    await flushPromises()

    expect(draftStore.temperature).toBeUndefined()
    expect(draftStore.contextLength).toBeUndefined()
    expect(draftStore.maxTokens).toBeUndefined()
    expect(draftStore.thinkingBudget).toBeUndefined()
    expect((wrapper.vm as any).localSettings.temperature).toBe(0.2)
    expect((wrapper.vm as any).localSettings.contextLength).toBe(32000)
    expect((wrapper.vm as any).localSettings.maxTokens).toBe(2048)
    expect((wrapper.vm as any).localSettings.thinkingBudget).toBe(256)
  })

  it('uses ACP model id for the displayed icon', async () => {
    const { wrapper } = await setup({
      agentId: 'dimcode-acp',
      hasActiveSession: true,
      activeProviderId: 'acp',
      activeModelId: 'dimcode-acp'
    })

    expect(wrapper.find('.model-icon-stub').attributes('data-model-id')).toBe('dimcode-acp')
  })

  it('uses model-family icons in custom-provider pickers and falls back for unknown models', async () => {
    const providerId = 'custom-provider'
    const modelIds = [
      'deepseek-chat',
      'openrouter/google/gemini-3.1-pro',
      'opaque-model',
      'openrouter/opaque-model'
    ]
    const { wrapper } = await setup({
      agentId: 'deepchat',
      defaultModel: { providerId, modelId: modelIds[0] },
      extraModelGroups: [
        {
          providerId,
          models: modelIds.map((id) => ({ id, name: 'Friendly model label' }))
        }
      ]
    })
    const picker = wrapper.get('[data-testid="app-model-switcher"]')
    expect(picker.get('.model-icon-stub').attributes('data-model-id')).toBe('deepseek')
    for (const [modelId, iconId] of [
      [modelIds[0], 'deepseek'],
      [modelIds[1], 'gemini'],
      [modelIds[2], providerId],
      [modelIds[3], providerId]
    ]) {
      expect(
        wrapper
          .get(
            `[data-testid="model-option"][data-provider-id="${providerId}"][data-model-id="${modelId}"] .model-icon-stub`
          )
          .attributes('data-model-id')
      ).toBe(iconId)
    }
    const selectedOption = '[data-testid="model-option"][aria-pressed="true"]'
    expect(wrapper.get(selectedOption).attributes('data-model-id')).toBe(modelIds[0])
    await wrapper
      .get(`[data-testid="model-option"][data-model-id="${modelIds[3]}"]`)
      .trigger('click')
    await flushPromises()
    expect(wrapper.get(selectedOption).attributes('data-model-id')).toBe(modelIds[3])
    expect(picker.get('.model-icon-stub').attributes('data-model-id')).toBe(providerId)
  })

  it.each([
    ['openrouter/google/gemini-3.1-pro', 'gemini'],
    ['openrouter/opaque-model', null]
  ])('matches the ACP model name without branding its namespace: %s', async (modelId, iconId) => {
    const { wrapper } = await setup({
      agentId: 'acp-agent',
      hasActiveSession: true,
      activeProviderId: 'acp',
      acpSessionConfig: createAcpConfigState({}, modelId)
    })
    const model = wrapper.get('.acp-inline-option[data-option-id="model"]')
    if (iconId) {
      expect(model.get('.model-icon-stub').attributes('data-model-id')).toBe(iconId)
    } else {
      expect(model.get('.icon-stub').attributes('data-icon')).toBe('lucide:cpu')
    }
  })

  it('defers ACP process warmup until startup deferred tasks are released', async () => {
    const { providerRuntime, flushStartupDeferredTasks } = await setup({
      agentId: 'acp-agent',
      hasActiveSession: false,
      projectPath: '/tmp/workspace',
      deferStartupTasks: true
    })

    expect(providerRuntime.warmupAcpProcess).not.toHaveBeenCalled()
    expect(providerRuntime.getAcpProcessConfigOptions).not.toHaveBeenCalled()

    await flushStartupDeferredTasks()

    expect(providerRuntime.warmupAcpProcess).toHaveBeenCalledWith('acp-agent', '/tmp/workspace')
    expect(providerRuntime.getAcpProcessConfigOptions).toHaveBeenCalledWith(
      'acp-agent',
      '/tmp/workspace'
    )
  })

  it('shows only the ACP badge and MCP when no ACP config data is available', async () => {
    const { wrapper, providerRuntime } = await setup({
      agentId: 'acp-agent',
      hasActiveSession: false,
      projectPath: null,
      acpProcessConfig: null
    })

    expect(providerRuntime.warmupAcpProcess).toHaveBeenCalledWith('acp-agent', undefined)
    expect(providerRuntime.getAcpProcessConfigOptions).toHaveBeenCalledWith('acp-agent', undefined)
    expect(wrapper.find('.acp-agent-badge').exists()).toBe(true)
    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(0)
    expect(wrapper.find('.acp-overflow-button').exists()).toBe(false)
    expect(wrapper.find('.mcp-indicator-stub').exists()).toBe(true)
    expect(wrapper.text()).not.toContain('chat.permissionMode.fullAccess')
    expect((wrapper.vm as any).acpConfigReadOnly).toBe(true)
  })

  it('shows ACP badge loading while warmup config is pending without cache', async () => {
    const pendingWarmup = createDeferred<AcpConfigState | null>()
    const { wrapper, providerRuntime, agentStore, projectStore } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false
    })

    providerRuntime.getAcpProcessConfigOptions.mockImplementation(() => pendingWarmup.promise)
    projectStore.selectedProject = { path: '/tmp/workspace' }
    agentStore.selectedAgentId = 'acp-agent'
    await flushPromises()

    expect(providerRuntime.warmupAcpProcess).toHaveBeenLastCalledWith('acp-agent', '/tmp/workspace')
    expect(wrapper.find('.acp-agent-badge').exists()).toBe(true)
    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(true)
    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(0)
    expect(wrapper.find('.acp-overflow-button').exists()).toBe(false)
    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(true)

    pendingWarmup.resolve(createAcpConfigState())
    await flushPromises()
  })

  it('exposes warmup loading to the composer Agent selector without duplicating the badge', async () => {
    const pendingWarmup = createDeferred<AcpConfigState | null>()
    const { wrapper, providerRuntime, agentStore } = await setup({
      agentId: 'deepchat',
      hasActiveSession: false,
      showAgentBadge: false
    })
    providerRuntime.getAcpProcessConfigOptions.mockImplementation(() => pendingWarmup.promise)
    agentStore.selectedAgentId = 'acp-agent'
    await flushPromises()
    expect(wrapper.find('.acp-agent-badge').exists()).toBe(false)
    expect((wrapper.vm as any).isAcpConfigLoading).toBe(true)

    pendingWarmup.resolve(createAcpConfigState())
    await flushPromises()
    expect((wrapper.vm as any).isAcpConfigLoading).toBe(false)
    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(3)
  })

  it('clears ACP badge loading when the current warmup config-ready event arrives', async () => {
    const pendingWarmup = createDeferred<AcpConfigState | null>()
    const processConfig = createAcpConfigState({}, 'gpt-5')
    const { wrapper, providerRuntime, agentStore, projectStore, emitAcpConfigOptionsReady } =
      await setup({
        agentId: 'deepchat',
        hasActiveSession: false
      })

    providerRuntime.getAcpProcessConfigOptions.mockImplementation(() => pendingWarmup.promise)
    projectStore.selectedProject = { path: '/tmp/workspace' }
    agentStore.selectedAgentId = 'acp-agent'
    await flushPromises()

    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(true)

    emitAcpConfigOptionsReady({
      agentId: 'acp-agent',
      workdir: '/tmp/workspace',
      configState: processConfig
    })
    await flushPromises()

    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(false)
    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(3)

    pendingWarmup.resolve(processConfig)
    await flushPromises()
  })

  it('keeps ACP badge loading when an old agent warmup event arrives after switching agents', async () => {
    const pendingWarmup = createDeferred<AcpConfigState | null>()
    const claudeConfig = createAcpConfigState({}, 'gpt-5-mini')
    const { wrapper, providerRuntime, agentStore, projectStore, emitAcpConfigOptionsReady } =
      await setup({
        agentId: 'deepchat',
        hasActiveSession: false
      })

    providerRuntime.getAcpProcessConfigOptions.mockImplementation(() => pendingWarmup.promise)
    projectStore.selectedProject = { path: '/tmp/workspace' }

    agentStore.selectedAgentId = 'codex'
    await flushPromises()
    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(true)

    agentStore.selectedAgentId = 'claude'
    await flushPromises()

    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(true)
    expect((wrapper.vm as any).acpConfigState).toBeNull()

    emitAcpConfigOptionsReady({
      agentId: 'codex',
      workdir: '/tmp/workspace',
      configState: createAcpConfigState({}, 'gpt-5')
    })
    await flushPromises()

    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(true)
    expect((wrapper.vm as any).acpConfigState).toBeNull()

    emitAcpConfigOptionsReady({
      agentId: 'claude',
      workdir: '/tmp/workspace',
      configState: claudeConfig
    })
    await flushPromises()

    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(false)
    expect((wrapper.vm as any).acpConfigState.options[0].currentValue).toBe('gpt-5-mini')

    pendingWarmup.resolve(claudeConfig)
    await flushPromises()
  })

  it('shows ACP warmup config inline before session id is ready', async () => {
    const processConfig = createAcpConfigState({}, 'gpt-5')
    const { wrapper, providerRuntime } = await setup({
      agentId: 'acp-agent',
      hasActiveSession: false,
      projectPath: '/tmp/workspace',
      acpProcessConfig: processConfig
    })

    expect(providerRuntime.warmupAcpProcess).toHaveBeenCalledWith('acp-agent', '/tmp/workspace')
    expect(providerRuntime.getAcpProcessConfigOptions).toHaveBeenCalledWith(
      'acp-agent',
      '/tmp/workspace'
    )
    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(3)
    expect(wrapper.find('.acp-inline-option[data-option-id="model"]').exists()).toBe(true)
    expect(wrapper.find('.acp-inline-option[data-option-id="thought_level"]').exists()).toBe(true)
    expect(wrapper.find('.acp-inline-option[data-option-id="mode"]').exists()).toBe(true)
    expect(
      wrapper.findAll('.acp-inline-option').map((control) => control.attributes('data-option-id'))
    ).toEqual(['model', 'mode', 'thought_level'])
    expect(wrapper.find('.acp-inline-option[data-option-id="safe_edits"]').exists()).toBe(false)
    const modelControl = wrapper.find('.acp-inline-option[data-option-id="model"]')
    expect(modelControl.attributes('aria-label')).toBe('Model: gpt-5')
    expect(modelControl.find('.model-icon-stub').attributes('data-model-id')).toBe('gpt')
    expect(
      wrapper.find('.acp-inline-option[data-option-id="mode"] .icon-stub').attributes('data-icon')
    ).toBe('lucide:workflow')
    expect(
      wrapper
        .find('.acp-inline-option[data-option-id="thought_level"] .icon-stub')
        .attributes('data-icon')
    ).toBe('lucide:settings-2')
    expect(wrapper.find('.acp-overflow-button').exists()).toBe(true)
    expect(wrapper.findAll('.acp-overflow-option')).toHaveLength(1)
    expect(wrapper.find('.acp-overflow-option[data-option-id="safe_edits"]').exists()).toBe(true)
    expect(wrapper.find('.acp-inline-option-title[data-option-id="model"]').text()).toBe('Model')
    expect(wrapper.find('.acp-inline-option-title[data-option-id="thought_level"]').text()).toBe(
      'Thought Level'
    )
    expect(wrapper.find('.acp-inline-option-title[data-option-id="mode"]').text()).toBe('Mode')
    const statusGroups = wrapper.findAll('div.flex.items-center.gap-1')
    const rightActions = statusGroups.at(-1)
    expect(rightActions?.element.lastElementChild?.classList.contains('mcp-indicator-stub')).toBe(
      true
    )
    expect((wrapper.vm as any).acpConfigReadOnly).toBe(true)
  })

  it('treats empty ACP config options as a loaded state', async () => {
    const emptyConfig: AcpConfigState = {
      source: 'configOptions',
      options: []
    }
    const { wrapper } = await setup({
      agentId: 'acp-agent',
      hasActiveSession: false,
      projectPath: '/tmp/workspace',
      acpProcessConfig: emptyConfig
    })

    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(false)
    expect((wrapper.vm as any).acpConfigState).toEqual(emptyConfig)
    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(0)
    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(false)
  })

  it('renders ACP select option labels instead of raw values', async () => {
    const processConfig = createAcpConfigState({}, 'gpt-5')
    processConfig.options[0] = {
      ...processConfig.options[0],
      currentValue: 'gpt-5',
      options: [
        { value: 'gpt-5', label: 'GPT Five' },
        { value: 'gpt-5-mini', label: 'GPT Five Mini' }
      ]
    }
    const { wrapper } = await setup({
      agentId: 'acp-agent',
      hasActiveSession: false,
      projectPath: '/tmp/workspace',
      acpProcessConfig: processConfig
    })

    const modelOption = wrapper.find('.acp-inline-option[data-option-id="model"]')
    expect(modelOption.text()).toContain('GPT Five')
    expect(modelOption.attributes('title')).toBe('GPT Five')
  })

  it('isolates warmup config cache by ACP agent id', async () => {
    const codexConfig = createAcpConfigState({}, 'gpt-5')
    const claudeConfig = createAcpConfigState({}, 'gpt-5-mini')
    const pendingWarmup = createDeferred<AcpConfigState | null>()
    const { wrapper, providerRuntime, agentStore, emitAcpConfigOptionsReady } = await setup({
      agentId: 'codex',
      hasActiveSession: false,
      projectPath: '/tmp/workspace',
      acpProcessConfig: codexConfig
    })

    expect((wrapper.vm as any).acpConfigState.options[0].currentValue).toBe('gpt-5')
    expect(wrapper.find('.acp-inline-option[data-option-id="model"]').attributes('title')).toBe(
      'gpt-5'
    )

    providerRuntime.getAcpProcessConfigOptions.mockImplementation(() => pendingWarmup.promise)

    agentStore.selectedAgentId = 'claude'
    await flushPromises()

    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(0)
    expect(wrapper.find('.acp-overflow-button').exists()).toBe(false)
    expect((wrapper.vm as any).acpConfigState).toBeNull()

    emitAcpConfigOptionsReady({
      agentId: 'codex',
      workdir: '/tmp/workspace',
      configState: codexConfig
    })
    await flushPromises()

    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(0)
    expect((wrapper.vm as any).acpConfigState).toBeNull()

    emitAcpConfigOptionsReady({
      agentId: 'claude',
      workdir: '/tmp/workspace',
      configState: claudeConfig
    })
    await flushPromises()

    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(3)
    expect((wrapper.vm as any).acpConfigState.options[0].currentValue).toBe('gpt-5-mini')
    expect(wrapper.find('.acp-inline-option[data-option-id="model"]').attributes('title')).toBe(
      'gpt-5-mini'
    )

    agentStore.selectedAgentId = 'codex'
    await flushPromises()

    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(3)
    expect((wrapper.vm as any).acpConfigState.options[0].currentValue).toBe('gpt-5')
    expect(wrapper.find('.acp-inline-option[data-option-id="model"]').attributes('title')).toBe(
      'gpt-5'
    )

    pendingWarmup.resolve(codexConfig)
    await flushPromises()
  })

  it('isolates warmup config cache by ACP workspace path', async () => {
    const firstWorkspaceConfig = createAcpConfigState({}, 'gpt-5')
    const { wrapper, providerRuntime, projectStore } = await setup({
      agentId: 'acp-agent',
      hasActiveSession: false,
      projectPath: '/tmp/workspace-one',
      acpProcessConfig: firstWorkspaceConfig
    })

    expect((wrapper.vm as any).acpConfigState.options[0].currentValue).toBe('gpt-5')

    providerRuntime.getAcpProcessConfigOptions.mockRejectedValueOnce(new Error('boom'))
    projectStore.selectedProject = { path: '/tmp/workspace-two' }
    await flushPromises()

    expect(providerRuntime.getAcpProcessConfigOptions).toHaveBeenLastCalledWith(
      'acp-agent',
      '/tmp/workspace-two'
    )
    expect(wrapper.find('.acp-agent-loading-indicator').exists()).toBe(false)
    expect((wrapper.vm as any).acpConfigState).toBeNull()
    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(0)
  })

  it('moves ACP overflow options into the gear popover', async () => {
    const { wrapper } = await setup({
      agentId: 'acp-agent',
      hasActiveSession: false,
      projectPath: '/tmp/workspace',
      acpProcessConfig: createOverflowAcpConfigState()
    })

    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(3)
    expect(wrapper.find('.acp-overflow-button').exists()).toBe(true)
    expect(wrapper.findAll('.acp-overflow-option')).toHaveLength(3)
    expect(wrapper.find('.acp-overflow-option[data-option-id="safe_edits"]').exists()).toBe(true)
    expect(wrapper.find('.acp-overflow-option[data-option-id="extra_select"]').exists()).toBe(true)
    expect(wrapper.find('.acp-overflow-option[data-option-id="extra_toggle"]').exists()).toBe(true)
  })

  it('keeps ACP session config read-only until session config finishes loading', async () => {
    const processConfig = createAcpConfigState({}, 'gpt-5')
    const sessionConfig = createAcpConfigState({}, 'gpt-5-mini')
    const pendingSessionConfig = createDeferred<AcpConfigState | null>()
    const { wrapper, agentSessionPresenter } = await setup({
      agentId: 'acp-agent',
      hasActiveSession: false,
      projectPath: '/tmp/workspace',
      acpProcessConfig: processConfig
    })

    agentSessionPresenter.getAcpSessionConfigOptions.mockImplementation(
      () => pendingSessionConfig.promise
    )

    await wrapper.setProps({ acpDraftSessionId: 'draft-1' })
    await flushPromises()

    expect(agentSessionPresenter.getAcpSessionConfigOptions).toHaveBeenCalledWith('draft-1')
    expect((wrapper.vm as any).acpConfigState).toBeNull()
    expect((wrapper.vm as any).acpConfigReadOnly).toBe(true)
    expect(wrapper.findAll('.acp-inline-option')).toHaveLength(0)

    pendingSessionConfig.resolve(sessionConfig)
    await flushPromises()

    expect((wrapper.vm as any).acpConfigState.options[0].currentValue).toBe('gpt-5-mini')
    expect((wrapper.vm as any).acpConfigReadOnly).toBe(false)
    expect(wrapper.find('.acp-inline-option[data-option-id="model"]').attributes('title')).toBe(
      'gpt-5-mini'
    )
  })

  it('switches from warmup config to session config and writes ACP options through the session presenter', async () => {
    const processConfig = createAcpConfigState({}, 'gpt-5')
    const sessionConfig = createAcpConfigState({}, 'gpt-5-mini')
    const { wrapper, agentSessionPresenter } = await setup({
      agentId: 'acp-agent',
      hasActiveSession: false,
      projectPath: '/tmp/workspace',
      acpProcessConfig: processConfig,
      acpSessionConfig: sessionConfig
    })

    expect(wrapper.text()).toContain('gpt-5')
    expect((wrapper.vm as any).acpConfigReadOnly).toBe(true)

    await wrapper.setProps({ acpDraftSessionId: 'draft-1' })
    await flushPromises()

    expect(agentSessionPresenter.getAcpSessionConfigOptions).toHaveBeenCalledWith('draft-1')
    expect(wrapper.text()).toContain('gpt-5-mini')
    expect((wrapper.vm as any).acpConfigReadOnly).toBe(false)
    ;(wrapper.vm as any).onAcpInlineOptionOpenChange('model', true)
    expect((wrapper.vm as any).acpInlineOpenOptionId).toBe('model')

    await wrapper
      .find('.acp-inline-option-item[data-option-id="model"][data-value="gpt-5"]')
      .trigger('click')
    await flushPromises()

    expect(agentSessionPresenter.setAcpSessionConfigOption).toHaveBeenCalledWith(
      'draft-1',
      'model',
      'gpt-5'
    )
    expect((wrapper.vm as any).acpInlineOpenOptionId).toBeNull()
    expect((wrapper.vm as any).acpConfigState.options[0].currentValue).toBe('gpt-5')
  })
})
