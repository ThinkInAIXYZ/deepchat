import { beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, h, reactive } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import type { ReasoningEffort, Verbosity } from '../../../src/shared/types/model-db'
import type { PermissionMode } from '../../../src/shared/types/agent-interface'
import type { ToolModeOverride } from '../../../src/shared/toolMode'
import type { JSONContent } from '@tiptap/core'
import { WORKSPACE_EVENTS } from '@/events'

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const chatInputTriggerAttachMock = vi.fn()
const insertWorkspaceReferenceMock = vi.fn(() => true)
const chatInputClearPendingSkillsMock = vi.fn(() => {
  chatInputPendingSkillsSnapshotRef.value = []
})
const chatInputPendingSkillsSnapshotRef: { value: string[] } = { value: [] }
const chatInputDocumentSnapshotRef: { value: JSONContent | undefined } = { value: undefined }
const resolvingSessionReferences = reactive({ value: false })
const chatStatusBarOpenModelPickerMock = vi.fn(() => true)

const createChatInputBoxStub = () =>
  defineComponent({
    name: 'ChatInputBox',
    props: {
      modelValue: { type: String, default: '' },
      files: { type: Array, default: () => [] },
      sessionId: { type: String, default: null },
      workspacePath: { type: String, default: null },
      isAcpSession: { type: Boolean, default: false },
      supportsVision: { type: Boolean, default: null },
      editable: { type: Boolean, default: true },
      submitDisabled: { type: Boolean, default: false }
    },
    emits: [
      'update:modelValue',
      'update:files',
      'submit',
      'command-submit',
      'pending-skills-change',
      'draft-change',
      'switch-vision-model'
    ],
    setup(props, { expose, slots }) {
      expose({
        triggerAttach: chatInputTriggerAttachMock,
        insertWorkspaceReference: insertWorkspaceReferenceMock,
        isResolvingSessionReferences: () => resolvingSessionReferences.value,
        getPendingSkillsSnapshot: () => [...chatInputPendingSkillsSnapshotRef.value],
        setPendingSkills: (skills: string[]) => {
          chatInputPendingSkillsSnapshotRef.value = [...skills]
        },
        getDocumentSnapshot: () => chatInputDocumentSnapshotRef.value,
        restoreDocumentSnapshot: (document: JSONContent) => {
          chatInputDocumentSnapshotRef.value = document
        },
        clearPendingSkills: chatInputClearPendingSkillsMock
      })
      return () =>
        h(
          'div',
          {
            'data-testid': 'chat-input-box',
            'data-submit-disabled': String(props.submitDisabled),
            'data-agent-id': props.agentId,
            'data-editable': String(props.editable),
            'data-workspace-path': props.workspacePath ?? '',
            'data-is-acp-session': String(props.isAcpSession),
            'data-supports-vision':
              props.supportsVision === null ? 'unknown' : String(props.supportsVision)
          },
          slots.toolbar?.()
        )
    }
  })

const setup = async (options?: {
  panelInitiallyOpen?: boolean
  ensureAcpDraftSession?: (input: {
    agentId: string
    projectDir: string
    permissionMode?: string
  }) => Promise<
    | {
        status: 'ready'
        session: { id: string; providerId?: string; modelId?: string }
      }
    | {
        status: 'auth_required'
        session: { id: string; providerId?: string; modelId?: string }
        challenge: {
          id: string
          agentId: string
          agentName: string
          workdir: string
          origin: 'draft_session'
          sessionId: string
          methods: Array<{
            id: string
            name: string
            type: 'agent' | 'terminal' | 'env_var' | 'unsupported'
            supported: boolean
          }>
        }
      }
    | null
  >
  selectedProject?: {
    path: string
    name: string
  } | null
  isDirectory?: boolean | ((path: string) => Promise<boolean> | boolean)
  selectionSource?: 'manual' | 'default' | 'agent' | 'none'
  defaultProjectPath?: string | null
  defaultChatWorkspacePath?: string | null
  defaultModel?: { providerId: string; modelId: string }
  preferredModel?: { providerId: string; modelId: string }
  resolvedAgentConfig?: Record<string, unknown>
  resolveDeepChatAgentConfig?: (agentId: string) => Promise<Record<string, unknown>>
  selectedAgentId?: string
  selectedAgentType?: 'deepchat' | 'acp'
  newConversationProjectDirIntent?: {
    id: number
    projectDir: string | null
    consumed?: boolean
  } | null
  deferStartupTasks?: boolean
  modelStoreInitialized?: boolean
  initializeModels?: () => Promise<void>
  modelCapabilities?: Record<
    string,
    {
      supportsAudioInput: boolean
      supportsSearch?: boolean
      searchExecution?: 'provider'
    }
  >
}) => {
  vi.resetModules()
  vi.doMock('pinia', () => vi.importActual('pinia'))
  chatInputTriggerAttachMock.mockReset()
  chatInputClearPendingSkillsMock.mockClear()
  chatInputPendingSkillsSnapshotRef.value = []
  chatInputDocumentSnapshotRef.value = undefined
  chatStatusBarOpenModelPickerMock.mockClear()
  const initialSelectedProject = Object.prototype.hasOwnProperty.call(
    options ?? {},
    'selectedProject'
  )
    ? (options?.selectedProject ?? null)
    : {
        path: '/tmp/workspace',
        name: 'workspace'
      }

  const projectStore = reactive({
    selectedProject: initialSelectedProject as { path: string; name: string } | null,
    selectedProjectName: initialSelectedProject?.name ?? 'workspace',
    selectionSource: options?.selectionSource ?? 'manual',
    defaultProjectPath: options?.defaultProjectPath ?? null,
    defaultChatWorkspacePath: options?.defaultChatWorkspacePath ?? null,
    ensureChatWorkspace: vi.fn(async () => {
      projectStore.defaultChatWorkspacePath ??= '/tmp/chats'
      return projectStore.defaultChatWorkspacePath
    }),
    projects: [],
    environments: [],
    archivedEnvironments: [],
    removedEnvironments: [],
    selectProject: vi.fn(
      (path: string | null, source: 'manual' | 'default' | 'agent' | 'none' = 'manual') => {
        projectStore.selectionSource = source
        projectStore.selectedProject = path
          ? {
              path,
              name: path.split(/[/\\]/).pop() ?? path
            }
          : null
      }
    ),
    openFolderPicker: vi.fn()
  })

  const initialProjectDirIntent = options?.newConversationProjectDirIntent
    ? {
        ...options.newConversationProjectDirIntent,
        consumed: options.newConversationProjectDirIntent.consumed ?? false
      }
    : null
  const sessionStore = reactive({
    createSession: vi.fn().mockResolvedValue(undefined),
    selectSession: vi.fn().mockResolvedValue(undefined),
    sendMessage: vi.fn().mockResolvedValue(undefined),
    newConversationProjectDirIntent: initialProjectDirIntent,
    consumeNewConversationProjectDirIntent: vi.fn((intentId: number) => {
      const intent = sessionStore.newConversationProjectDirIntent
      if (!intent || intent.id !== intentId || intent.consumed) {
        return
      }
      sessionStore.newConversationProjectDirIntent = { ...intent, consumed: true }
    })
  })

  const selectedAgentId = options?.selectedAgentId ?? 'acp-agent'
  const selectedAgentType = options?.selectedAgentType ?? 'acp'
  const agentStore = reactive({
    selectedAgentId,
    selectedAgent: {
      id: selectedAgentId,
      name: selectedAgentId,
      type: selectedAgentType,
      enabled: true
    }
  })

  const getChatSelectableModelGroups = () => modelStore.enabledModels

  const modelStore = reactive({
    initialized: options?.modelStoreInitialized ?? true,
    initialize: vi.fn().mockImplementation(async () => {
      if (options?.initializeModels) {
        await options.initializeModels()
      }
      modelStore.initialized = true
    }),
    enabledModels: [],
    get chatSelectableModelGroups() {
      return getChatSelectableModelGroups()
    },
    findChatSelectableModel: vi.fn((providerId: string, modelId: string) => {
      const group = getChatSelectableModelGroups().find((entry) => entry.providerId === providerId)
      const model = group?.models.find((entry) => entry.id === modelId)
      if (!group || !model) {
        return null
      }
      return { providerId, providerName: providerId, model }
    }),
    pickFirstChatSelectableModel: vi.fn(() => {
      const firstGroup = getChatSelectableModelGroups()[0]
      const firstModel = firstGroup?.models[0]
      return firstGroup && firstModel
        ? {
            providerId: firstGroup.providerId,
            providerName: firstGroup.providerId,
            model: firstModel
          }
        : null
    })
  })

  const { createPinia } = await import('pinia')
  const { useDraftStore } =
    await vi.importActual<typeof import('@/stores/ui/draft')>('@/stores/ui/draft')
  const draftStore = Object.assign(useDraftStore(createPinia()), {
    projectDir: projectStore.selectedProject?.path ?? undefined,
    providerId: undefined as string | undefined,
    modelId: undefined as string | undefined,
    permissionMode: 'full_access' as PermissionMode,
    disabledAgentTools: [] as string[],
    toolModeOverride: null as ToolModeOverride,
    systemPrompt: undefined as string | undefined,
    temperature: undefined as number | undefined,
    contextLength: undefined as number | undefined,
    maxTokens: undefined as number | undefined,
    thinkingBudget: undefined as number | undefined,
    reasoningEffort: undefined as ReasoningEffort | undefined,
    verbosity: undefined as Verbosity | undefined,
    toGenerationSettings: vi.fn(() => undefined),
    resetGenerationSettings: vi.fn()
  })

  const configClient = {
    getSetting: vi.fn((key: string) => {
      if (key === 'defaultModel') {
        return Promise.resolve(options?.defaultModel)
      }
      if (key === 'preferredModel') {
        return Promise.resolve(options?.preferredModel)
      }
      return Promise.resolve(undefined)
    }),
    resolveDeepChatAgentConfig: vi.fn(
      options?.resolveDeepChatAgentConfig ??
        (() =>
          Promise.resolve(
            options?.resolvedAgentConfig ?? {
              disabledAgentTools: [],
              permissionMode: 'full_access'
            }
          ))
    )
  }

  const sessionClient = {
    createDraftSession: vi.fn().mockResolvedValue({ sessionId: 'workspace-draft-1' }),
    discardDraftSession: vi.fn().mockResolvedValue({ discarded: true }),
    ensureAcpDraftSession: vi.fn().mockImplementation(
      options?.ensureAcpDraftSession ??
        (() => {
          return Promise.resolve({ status: 'ready', session: { id: 'draft-1' } })
        })
    )
  }
  const chatClient = {
    cancelSubmission: vi.fn().mockResolvedValue({ cancelled: true })
  }
  const modelClient = {
    getCapabilities: vi.fn(({ providerId, modelId }: { providerId: string; modelId: string }) => {
      const capabilities = options?.modelCapabilities?.[`${providerId}:${modelId}`]
      return Promise.resolve(capabilities ?? { supportsAudioInput: true })
    }),
    getModelConfig: vi.fn().mockResolvedValue({ speechRecognition: false }),
    transcribeAudio: vi.fn(),
    onModelConfigChanged: vi.fn(() => vi.fn()),
    onModelsChanged: vi.fn(() => vi.fn()),
    onModelStatusChanged: vi.fn(() => vi.fn())
  }
  let providersChangedListener: ((payload: { providerIds?: string[] }) => void) | null = null
  const providerClient = {
    onProvidersChanged: vi.fn((listener: (payload: { providerIds?: string[] }) => void) => {
      providersChangedListener = listener
      return vi.fn()
    })
  }
  const isDirectoryMock = vi.fn((path: string) => {
    const resolver = options?.isDirectory ?? true
    return Promise.resolve(typeof resolver === 'function' ? resolver(path) : resolver)
  })
  const startupDeferredTasks: Array<() => void | Promise<void>> = []

  const pageRouterStore = reactive({ newThreadRefreshKey: 0 })
  const sidepanelStore = reactive({
    open: options?.panelInitiallyOpen ?? false,
    sessionStates: {} as Record<string, unknown>,
    toggleWorkspace: vi.fn(() => {
      sidepanelStore.open = !sidepanelStore.open
    }),
    closePanel: vi.fn(() => {
      sidepanelStore.open = false
    }),
    clearFile: vi.fn(),
    clearDiff: vi.fn(),
    disposeSessionState: vi.fn()
  })
  vi.doMock('@/stores/ui/sidepanel', () => ({ useSidepanelStore: () => sidepanelStore }))
  vi.doMock('@/stores/ui/pageRouter', () => ({ usePageRouterStore: () => pageRouterStore }))
  vi.doMock('@/stores/ui/project', () => ({
    useProjectStore: () => projectStore
  }))
  vi.doMock('@/stores/ui/session', () => ({
    useSessionStore: () => sessionStore
  }))
  vi.doMock('@/features/chat-session/store', () => ({
    useChatSessionStore: () => sessionStore
  }))
  vi.doMock('@/stores/ui/agent', () => ({
    useAgentStore: () => agentStore
  }))
  vi.doMock('@/stores/modelStore', () => ({
    useModelStore: () => modelStore
  }))
  vi.doMock('@/stores/ui/draft', () => ({
    useDraftStore: () => draftStore
  }))
  vi.doMock('@api/ConfigClient', () => ({
    createConfigClient: vi.fn(() => configClient)
  }))
  vi.doMock('@api/SessionClient', () => ({
    createSessionClient: vi.fn(() => sessionClient)
  }))
  vi.doMock('@api/ChatClient', () => ({
    createChatClient: vi.fn(() => chatClient)
  }))
  vi.doMock('@api/ModelClient', () => ({
    createModelClient: vi.fn(() => modelClient)
  }))
  vi.doMock('@api/ProviderClient', () => ({
    createProviderClient: vi.fn(() => providerClient)
  }))
  vi.doMock('@api/FileClient', () => ({
    createFileClient: vi.fn(() => ({
      isDirectory: isDirectoryMock
    }))
  }))
  vi.doMock('@/lib/startupDeferred', () => ({
    scheduleStartupDeferredTask: vi.fn((task: () => void | Promise<void>) => {
      if (options?.deferStartupTasks) {
        startupDeferredTasks.push(task)
      } else {
        void task()
      }
      return () => {}
    })
  }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string) => key,
      locale: { value: 'zh-CN' }
    })
  }))

  vi.doMock('@/components/chat/ChatInputBox.vue', () => ({
    default: createChatInputBoxStub()
  }))
  vi.doMock('@/components/chat/ChatInputToolbar.vue', () => ({
    default: defineComponent({
      name: 'ChatInputToolbar',
      template: '<div><slot name="settings" /></div>'
    })
  }))
  vi.doMock('@/components/chat/ChatStatusBar.vue', () => ({
    default: defineComponent({
      name: 'ChatStatusBar',
      setup(_, { expose }) {
        expose({ openModelPicker: chatStatusBarOpenModelPickerMock })
        return () => h('div', { 'data-testid': 'chat-status-bar' })
      }
    })
  }))
  vi.doMock('@shadcn/components/ui/tooltip', () => ({
    TooltipProvider: passthrough('TooltipProvider')
  }))

  const NewThreadPage = (await import('@/pages/NewThreadPage.vue')).default
  const mountPage = () =>
    mount(NewThreadPage, {
      global: {
        stubs: {
          TooltipProvider: passthrough('TooltipProvider'),
          DcButton: passthrough('Button'),
          DropdownMenu: passthrough('DropdownMenu'),
          DropdownMenuTrigger: passthrough('DropdownMenuTrigger'),
          DropdownMenuContent: passthrough('DropdownMenuContent'),
          DropdownMenuItem: passthrough('DropdownMenuItem'),
          DropdownMenuLabel: passthrough('DropdownMenuLabel'),
          DropdownMenuSeparator: passthrough('DropdownMenuSeparator'),
          Icon: true,
          AcpAuthDialog: true,
          ChatInputToolbar: false
        }
      }
    })
  const wrapper = mountPage()

  await flushPromises()

  return {
    wrapper,
    sidepanelStore,
    pageRouterStore,
    mountPage,
    projectStore,
    sessionStore,
    agentStore,
    modelStore,
    draftStore,
    modelClient,
    emitProvidersChanged: (payload: { providerIds?: string[] }) =>
      providersChangedListener?.(payload),
    sessionClient,
    chatClient,
    chatStatusBarOpenModelPickerMock,
    isDirectoryMock,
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

describe('NewThreadPage ACP draft session bootstrap', () => {
  beforeEach(() => localStorage.clear())

  it('opens a local workspace without sending, inserts file references, and submits using the same identity', async () => {
    const {
      wrapper,
      sessionClient,
      sidepanelStore,
      draftStore,
      sessionStore,
      modelStore,
      projectStore
    } = await setup({
      selectedAgentId: 'deepchat',
      selectedAgentType: 'deepchat',
      panelInitiallyOpen: true
    })
    modelStore.enabledModels = [{ providerId: 'openai', models: [{ id: 'gpt-4', name: 'GPT-4' }] }]
    expect(sessionClient.createDraftSession).not.toHaveBeenCalled()
    expect(sidepanelStore.open).toBe(false)
    await wrapper.get('[data-testid="new-thread-workspace-toggle"]').trigger('click')
    await flushPromises()
    expect(sidepanelStore.open).toBe(true)
    expect(draftStore.workspaceSessionId).toBe('workspace-draft-1')
    expect(sessionStore.createSession).not.toHaveBeenCalled()
    window.dispatchEvent(
      new CustomEvent(WORKSPACE_EVENTS.INSERT_REFERENCE_REQUESTED, {
        detail: { sessionId: 'workspace-draft-1', filePath: '/tmp/workspace/README.md' }
      })
    )
    expect(insertWorkspaceReferenceMock).toHaveBeenCalledWith('/tmp/workspace/README.md')
    projectStore.selectProject('/different-project')
    await flushPromises()
    expect(sidepanelStore.clearFile).toHaveBeenCalledWith('workspace-draft-1')
    const input = wrapper.getComponent({ name: 'ChatInputBox' })
    input.vm.$emit('update:modelValue', 'Review this project')
    input.vm.$emit('submit')
    await flushPromises()
    expect(sessionStore.createSession).toHaveBeenCalledWith(
      expect.objectContaining({
        draftSessionId: 'workspace-draft-1',
        projectDir: '/different-project'
      })
    )
    wrapper.unmount()
  })

  it('discards a late workspace allocation after another new conversation starts', async () => {
    const { wrapper, sidepanelStore, sessionClient, pageRouterStore, draftStore } = await setup({
      selectedAgentId: 'deepchat',
      selectedAgentType: 'deepchat'
    })
    let resolveFirst!: (value: { sessionId: string }) => void
    sessionClient.createDraftSession
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveFirst = resolve
          })
      )
      .mockResolvedValueOnce({ sessionId: 'workspace-draft-2' })
    sidepanelStore.open = true
    await flushPromises()
    pageRouterStore.newThreadRefreshKey += 1
    await flushPromises()
    sidepanelStore.open = true
    await flushPromises()
    resolveFirst({ sessionId: 'workspace-draft-1' })
    await flushPromises()
    expect(draftStore.workspaceSessionId).toBe('workspace-draft-2')
    expect(sessionClient.discardDraftSession).toHaveBeenCalledWith('workspace-draft-1')
    wrapper.unmount()
  })

  it('restores separate agent drafts with attachments, skills and inline references', async () => {
    const { wrapper, agentStore } = await setup()
    const input = wrapper.getComponent({ name: 'ChatInputBox' })
    const file = { name: 'plan.md', path: '/tmp/plan.md', mimeType: 'text/markdown' }
    const document: JSONContent = {
      type: 'doc',
      content: [
        {
          type: 'paragraph',
          content: [
            { type: 'text', text: 'review ' },
            { type: 'mention', attrs: { id: 'workspace-file', label: 'src/main.ts' } },
            {
              type: 'fileAttachment',
              attrs: { fileName: file.name, filePath: file.path, mimeType: file.mimeType }
            },
            { type: 'skillChip', attrs: { skillName: 'review' } }
          ]
        }
      ]
    }
    chatInputDocumentSnapshotRef.value = document
    chatInputPendingSkillsSnapshotRef.value = ['review']
    input.vm.$emit('update:modelValue', 'review ')
    input.vm.$emit('pending-skills-change', ['review'])
    input.vm.$emit('update:files', [file])
    await flushPromises()

    agentStore.selectedAgentId = 'agent-b'
    await flushPromises()
    expect(input.props('modelValue')).toBe('')
    expect(input.props('files')).toEqual([])
    expect(chatInputPendingSkillsSnapshotRef.value).toEqual([])
    ;(wrapper.vm as any).message = 'draft B'
    await flushPromises()

    agentStore.selectedAgentId = 'acp-agent'
    await flushPromises()
    expect(input.props('modelValue')).toBe('review ')
    expect(input.props('files')).toEqual([file])
    expect(chatInputPendingSkillsSnapshotRef.value).toEqual(['review'])
    expect(chatInputDocumentSnapshotRef.value).toEqual(document)

    agentStore.selectedAgentId = 'agent-b'
    await flushPromises()
    expect(input.props('modelValue')).toBe('draft B')
    expect(input.props('files')).toEqual([])
  })

  it('clears only the originating draft after a send succeeds on another agent', async () => {
    const { wrapper, sessionStore, agentStore } = await setup()
    let resolveSend!: () => void
    sessionStore.sendMessage.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          resolveSend = resolve
        })
    )
    ;(wrapper.vm as any).message = 'submitted draft'
    await flushPromises()
    const sending = (wrapper.vm as any).onSubmit()
    await flushPromises()
    agentStore.selectedAgentId = 'agent-b'
    await flushPromises()
    ;(wrapper.vm as any).message = 'draft B'
    await flushPromises()
    resolveSend()
    await sending
    await flushPromises()
    expect((wrapper.vm as any).message).toBe('draft B')
    expect(localStorage.getItem('deepchat.composerDraft.v1.new-thread:acp-agent')).toBeNull()
    agentStore.selectedAgentId = 'acp-agent'
    await flushPromises()
    expect((wrapper.vm as any).message).toBe('')
  })

  it('labels an explicit no-project DeepChat draft as chats and submits null projectDir', async () => {
    const { wrapper, sessionStore, agentStore, modelStore } = await setup({
      selectedProject: {
        path: '/Users/test/Documents/DeepChat',
        name: 'DeepChat'
      },
      defaultProjectPath: '/Users/test/Documents/DeepChat',
      defaultChatWorkspacePath: '/Users/test/Documents/DeepChat'
    })

    agentStore.selectedAgentId = 'deepchat'
    modelStore.enabledModels = [
      {
        providerId: 'openai',
        models: [{ id: 'gpt-4', name: 'GPT-4' }]
      }
    ]
    await flushPromises()

    ;(wrapper.vm as any).clearSelectedProject()
    await flushPromises()

    expect(wrapper.get('[data-testid="new-thread-project-trigger"]').text()).toContain(
      'chat.sidebar.chats'
    )
    expect(
      wrapper.get('[data-testid="new-thread-project-trigger-icon"]').attributes('data-icon')
    ).toBe('lucide:message-square')

    ;(wrapper.vm as any).message = 'hello no project'
    await (wrapper.vm as any).onSubmit()
    await flushPromises()

    expect(sessionStore.createSession).toHaveBeenCalledWith(
      expect.objectContaining({
        message: 'hello no project',
        agentId: 'deepchat',
        projectDir: null
      })
    )
  })

  it('reuses the ready Chats directory and prepares it again when a snapshot loses it', async () => {
    const { wrapper, projectStore, sessionClient } = await setup({
      selectedProject: null,
      defaultChatWorkspacePath: '/tmp/chats'
    })
    expect(projectStore.ensureChatWorkspace).not.toHaveBeenCalled()
    expect(sessionClient.ensureAcpDraftSession).toHaveBeenCalledWith(
      expect.objectContaining({ projectDir: '/tmp/chats' })
    )

    projectStore.defaultChatWorkspacePath = null
    await flushPromises()
    expect(projectStore.ensureChatWorkspace).toHaveBeenCalledOnce()
    expect(projectStore.defaultChatWorkspacePath).toBe('/tmp/chats')
    expect(wrapper.find('[data-testid="new-thread-workdir-status"]').exists()).toBe(false)
    expect(wrapper.find('[data-testid="new-thread-chat-workspace-retry"]').exists()).toBe(false)
  })

  it('keeps a retry control after Chats preparation fails and resumes ACP on retry', async () => {
    const { wrapper, projectStore, sessionClient } = await setup()
    projectStore.ensureChatWorkspace.mockRejectedValueOnce(new Error('Workspace is read-only'))
    projectStore.selectedProject = null
    await flushPromises()

    const retry = wrapper.get('[data-testid="new-thread-chat-workspace-retry"]')
    expect(retry.attributes('label')).toContain('Workspace is read-only')
    expect(wrapper.find('[data-testid="new-thread-workdir-status"]').exists()).toBe(false)
    expect(wrapper.get('[data-testid="chat-input-box"]').attributes('data-submit-disabled')).toBe(
      'true'
    )
    await retry.trigger('click')
    await flushPromises()

    expect(projectStore.ensureChatWorkspace).toHaveBeenCalledTimes(2)
    expect(wrapper.find('[data-testid="new-thread-chat-workspace-retry"]').exists()).toBe(false)
    expect(sessionClient.ensureAcpDraftSession).toHaveBeenLastCalledWith({
      agentId: 'acp-agent',
      projectDir: '/tmp/chats',
      permissionMode: 'full_access'
    })
    expect(wrapper.get('[data-testid="chat-input-box"]').attributes('data-submit-disabled')).toBe(
      'false'
    )
  })

  it('keeps default-model search capability while provider configuration refreshes', async () => {
    const capabilities = {
      'deepseek:deepseek-v4-flash': {
        supportsAudioInput: false,
        supportsSearch: true,
        searchExecution: 'provider' as const
      }
    }
    const { wrapper, draftStore, modelStore, modelClient, emitProvidersChanged } = await setup({
      selectedAgentId: 'deepchat',
      selectedAgentType: 'deepchat',
      defaultModel: { providerId: 'deepseek', modelId: 'deepseek-v4-flash' },
      modelCapabilities: capabilities
    })
    modelStore.enabledModels = [
      {
        providerId: 'deepseek',
        models: [{ id: 'deepseek-v4-flash', name: 'DeepSeek V4 Flash' }]
      }
    ]
    draftStore.providerId = 'deepseek'
    draftStore.modelId = 'deepseek-v4-flash'
    await flushPromises()
    expect((wrapper.vm as any).isSearchAvailable).toBe(true)

    draftStore.providerId = undefined
    draftStore.modelId = undefined
    await flushPromises()
    expect((wrapper.vm as any).isSearchAvailable).toBe(true)

    let resolveRefresh!: (capability: {
      supportsAudioInput: boolean
      supportsSearch: boolean
    }) => void
    const refresh = new Promise<{
      supportsAudioInput: boolean
      supportsSearch: boolean
    }>((resolve) => {
      resolveRefresh = resolve
    })
    const previousRequestCount = modelClient.getCapabilities.mock.calls.length
    modelClient.getCapabilities.mockReturnValueOnce(refresh)
    emitProvidersChanged({ providerIds: ['deepseek'] })
    await vi.waitFor(() =>
      expect(modelClient.getCapabilities).toHaveBeenCalledTimes(previousRequestCount + 1)
    )
    expect((wrapper.vm as any).isSearchAvailable).toBe(true)

    resolveRefresh({ supportsAudioInput: false, supportsSearch: false })
    await vi.waitFor(() => expect((wrapper.vm as any).isSearchAvailable).toBe(false))
  })

  it('cancels attachment preparation before opening the vision model picker', async () => {
    const { chatClient, chatStatusBarOpenModelPickerMock, wrapper } = await setup({
      selectedAgentId: 'deepchat',
      selectedAgentType: 'deepchat'
    })
    const submission = {
      submissionId: 'submission-1',
      cancelled: false,
      mainDispatched: true
    }
    ;(wrapper.vm as any).activeSubmission = submission
    ;(wrapper.vm as any).isPreparingAttachments = true

    wrapper.findComponent({ name: 'ChatInputBox' }).vm.$emit('switch-vision-model')
    await flushPromises()

    expect(submission.cancelled).toBe(true)
    expect(chatClient.cancelSubmission).toHaveBeenCalledWith('submission-1')
    expect(chatStatusBarOpenModelPickerMock).toHaveBeenCalledOnce()
    expect(chatClient.cancelSubmission.mock.invocationCallOrder[0]).toBeLessThan(
      chatStatusBarOpenModelPickerMock.mock.invocationCallOrder[0]!
    )
  })

  it('keeps a DeepChat draft when its folder is gone and submits after selecting a valid folder', async () => {
    const { wrapper, sessionStore, agentStore, modelStore, draftStore, projectStore } = await setup(
      {
        isDirectory: (path) => path === '/tmp/valid-workspace'
      }
    )

    agentStore.selectedAgentId = 'deepchat'
    await flushPromises()
    modelStore.enabledModels = [
      {
        providerId: 'openai',
        models: [{ id: 'gpt-4', name: 'GPT-4' }]
      }
    ]
    draftStore.providerId = 'openai'
    draftStore.modelId = 'gpt-4'
    ;(wrapper.vm as any).message = 'hello deepchat invalid workdir'

    expect(wrapper.find('[data-testid="new-thread-project-missing-warning"]').exists()).toBe(true)
    expect(wrapper.find('[data-testid="chat-input-box"]').attributes('data-submit-disabled')).toBe(
      'true'
    )

    await (wrapper.vm as any).onSubmit()
    await flushPromises()
    expect(sessionStore.createSession).not.toHaveBeenCalled()
    expect((wrapper.vm as any).message).toBe('hello deepchat invalid workdir')

    const replaceFolder = wrapper.get('[data-testid="new-thread-replace-folder"]')
    await replaceFolder.trigger('click')
    expect(projectStore.openFolderPicker).toHaveBeenCalledOnce()
    expect((wrapper.vm as any).message).toBe('hello deepchat invalid workdir')
    projectStore.openFolderPicker.mockImplementationOnce(async () => {
      projectStore.selectProject('/tmp/valid-workspace')
    })
    await replaceFolder.trigger('click')
    await flushPromises()
    expect(wrapper.find('[data-testid="new-thread-workdir-status"]').exists()).toBe(false)
    await (wrapper.vm as any).onSubmit()
    await flushPromises()

    expect(sessionStore.createSession).toHaveBeenCalledWith(
      expect.objectContaining({
        message: 'hello deepchat invalid workdir',
        agentId: 'deepchat',
        projectDir: '/tmp/valid-workspace'
      })
    )
  })

  it('cancels initial image preparation without clearing the new-thread draft', async () => {
    const { wrapper, sessionStore, modelStore, draftStore, chatClient } = await setup({
      selectedAgentId: 'deepchat',
      selectedAgentType: 'deepchat'
    })
    modelStore.enabledModels = [
      {
        providerId: 'openai',
        models: [{ id: 'gpt-4', name: 'GPT-4' }]
      }
    ]
    draftStore.providerId = 'openai'
    draftStore.modelId = 'gpt-4'
    const image = { name: 'scan.png', path: '/tmp/scan.png', mimeType: 'image/png' }
    let rejectCreate!: (error: Error) => void
    sessionStore.createSession.mockImplementationOnce(
      () =>
        new Promise<void>((_resolve, reject) => {
          rejectCreate = reject
        })
    )
    chatClient.cancelSubmission.mockImplementationOnce(async () => {
      const error = new Error('Aborted')
      error.name = 'AbortError'
      rejectCreate(error)
      return { cancelled: true }
    })
    ;(wrapper.vm as any).message = 'keep this'
    ;(wrapper.vm as any).attachedFiles = [image]

    const submit = (wrapper.vm as any).onSubmit()
    await vi.waitFor(() => expect(sessionStore.createSession).toHaveBeenCalledOnce())
    const submissionOptions = sessionStore.createSession.mock.calls[0]?.[1]
    ;(wrapper.vm as any).cancelSubmissionPreparation()
    await submit
    await flushPromises()

    expect(chatClient.cancelSubmission).toHaveBeenCalledWith(submissionOptions?.submissionId)
    expect((wrapper.vm as any).message).toBe('keep this')
    expect((wrapper.vm as any).attachedFiles).toEqual([image])
  })

  it.each([
    [{}, 'explicit'],
    [{ subagentEnabled: true, defaultOrchestrationPolicy: 'proactive' }, 'proactive'],
    [{ subagentEnabled: false, defaultOrchestrationPolicy: 'proactive' }, 'explicit']
  ])('initializes new-session collaboration from Agent config %j', async (config, policy) => {
    const { draftStore, wrapper } = await setup({
      selectedAgentId: 'deepchat',
      selectedAgentType: 'deepchat',
      resolvedAgentConfig: config
    })
    expect(draftStore.orchestrationPolicy).toBe(policy)
    wrapper.unmount()
  })

  it.each(['/agent-b', undefined])(
    'applies the next Agent default %s while retaining manual choices',
    async (agentBDefault) => {
      const { projectStore, agentStore } = await setup({
        selectedAgentId: 'writer-a',
        selectedAgentType: 'deepchat',
        selectionSource: 'default',
        selectedProject: null,
        defaultProjectPath: '/global',
        resolveDeepChatAgentConfig: async (id) => ({
          defaultProjectPath: id === 'writer-a' ? '/agent-a' : agentBDefault
        })
      })
      Object.assign(agentStore, {
        agents: [
          { id: 'writer-a', type: 'deepchat', name: 'A' },
          { id: 'writer-b', type: 'deepchat', name: 'B' }
        ]
      })
      expect(projectStore.selectedProject?.path).toBe('/agent-a')
      expect(projectStore.selectionSource).toBe('agent')
      agentStore.selectedAgentId = 'writer-b'
      await flushPromises()
      expect(projectStore.selectedProject?.path).toBe(agentBDefault ?? '/global')
      expect(projectStore.selectionSource).toBe(agentBDefault ? 'agent' : 'default')

      projectStore.selectProject('/manual', 'manual')
      agentStore.selectedAgentId = 'writer-a'
      await flushPromises()
      expect(projectStore.selectedProject?.path).toBe('/manual')
    }
  )

  it('fences stale agent defaults after a workspace intent arrives', async () => {
    const configResolvers: Array<(config: Record<string, unknown>) => void> = []
    const { projectStore, draftStore, sessionStore } = await setup({
      selectedAgentId: 'deepchat',
      selectedAgentType: 'deepchat',
      resolveDeepChatAgentConfig: () =>
        new Promise((resolve) => {
          configResolvers.push(resolve)
        })
    })

    expect(configResolvers).toHaveLength(1)

    sessionStore.newConversationProjectDirIntent = {
      id: 1,
      projectDir: '/workspaces/design',
      consumed: false
    }
    await Promise.resolve()
    expect(configResolvers).toHaveLength(2)

    configResolvers[1]({
      defaultProjectPath: '/workspaces/agent-writer',
      disabledAgentTools: [],
      permissionMode: 'full_access'
    })
    await flushPromises()

    configResolvers[0]({
      defaultProjectPath: '/workspaces/agent-writer',
      disabledAgentTools: [],
      permissionMode: 'full_access'
    })
    await flushPromises()

    expect(projectStore.selectedProject).toEqual({
      path: '/workspaces/design',
      name: 'design'
    })
    expect(draftStore.projectDir).toBe('/workspaces/design')
    expect(sessionStore.consumeNewConversationProjectDirIntent).toHaveBeenCalledTimes(1)
  })

  it('preserves the local draft and retries setup after authentication succeeds', async () => {
    let callCount = 0
    const ensureAcpDraftSession = vi.fn(async () => {
      callCount += 1
      if (callCount === 1) {
        return {
          status: 'auth_required' as const,
          session: { id: 'draft-auth', providerId: 'acp', modelId: 'acp-agent' },
          challenge: {
            id: 'challenge-1',
            agentId: 'acp-agent',
            agentName: 'ACP Agent',
            workdir: '/tmp/workspace',
            origin: 'draft_session' as const,
            sessionId: 'draft-auth',
            methods: [
              {
                id: 'browser-login',
                name: 'Browser login',
                type: 'terminal' as const,
                supported: true
              }
            ]
          }
        }
      }
      return { status: 'ready' as const, session: { id: 'draft-auth' } }
    })
    const { wrapper } = await setup({ ensureAcpDraftSession })

    expect((wrapper.vm as any).acpDraftSessionId).toBe('draft-auth')
    expect((wrapper.vm as any).acpAuthChallenge?.id).toBe('challenge-1')
    expect(wrapper.get('[data-testid="chat-input-box"]').attributes('data-submit-disabled')).toBe(
      'true'
    )

    await (wrapper.vm as any).handleAcpAuthSucceeded()
    await flushPromises()

    expect(ensureAcpDraftSession).toHaveBeenCalledTimes(2)
    expect((wrapper.vm as any).acpDraftSessionId).toBe('draft-auth')
    expect((wrapper.vm as any).acpAuthChallenge).toBeNull()
    expect(wrapper.get('[data-testid="chat-input-box"]').attributes('data-submit-disabled')).toBe(
      'false'
    )
  })
})
