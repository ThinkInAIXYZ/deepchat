import { describe, expect, it, vi } from 'vitest'
import logger from '@shared/logger'
import type {
  DeepChatSessionState,
  SessionGenerationSettings,
  SessionRecord,
  SessionWithState
} from '@shared/types/agent-interface'
import type { LLM_PROVIDER, ModelConfig } from '@shared/types/provider'
import type { ProviderSettingsPort } from '@/provider/settings'
import { PERSISTED_REASONING_EFFORT_RESET } from '@/session/data/contracts'
import { DesktopSessionState } from '@/session/desktopSessionState'
import { SessionLifecycle, type SessionLifecycleDependencies } from '@/session/lifecycle'
import { SessionDeletionGate } from '@/session/deletionGate'
import { SessionAssignment } from '@/session/assignment'
import { DimModelCatalog } from '@/agent/dim/modelCatalog'
import { DimSessionSettings } from '@/agent/dim/sessionSettings'
import type { ToolModeOverride } from '@shared/toolMode'
import { dimDatabase } from '../agent/dim/fixtures/database'

const createRecord = (overrides: Partial<SessionRecord> = {}): SessionRecord => ({
  id: 'existing',
  agentId: 'deepchat',
  title: 'Session',
  projectDir: '/repo',
  isPinned: false,
  isDraft: false,
  sessionKind: 'regular',
  parentSessionId: null,
  subagentMeta: null,
  orchestrationPolicy: 'explicit',
  createdAt: 100,
  updatedAt: 200,
  ...overrides
})

function createHarness(initialSessions: SessionRecord[] = []) {
  const records = new Map<string, SessionRecord>([
    ['parent', createRecord({ id: 'parent' })],
    ...initialSessions.map((session): [string, SessionRecord] => [session.id, session])
  ])
  const runtimeSessions = new Map<
    string,
    {
      kind: 'deepchat' | 'acp'
      initialize: ReturnType<typeof vi.fn>
      isInitialized: ReturnType<typeof vi.fn>
      snapshot: ReturnType<typeof vi.fn>
      getGenerationSettings: ReturnType<typeof vi.fn>
      setPermissionMode: ReturnType<typeof vi.fn>
      close: ReturnType<typeof vi.fn>
    }
  >()
  const order: string[] = []
  let sequence = 0

  const getRuntime = (sessionId: string) => {
    const existing = runtimeSessions.get(sessionId)
    if (existing) return existing

    let initialized = false
    let state: DeepChatSessionState | null = null
    const kind = records.get(sessionId)?.agentId.startsWith('acp') ? 'acp' : 'deepchat'
    const runtime = {
      kind,
      initialize: vi.fn(
        async (config: {
          providerId: string
          modelId: string
          permissionMode: DeepChatSessionState['permissionMode']
        }) => {
          order.push(`initialize:${sessionId}`)
          initialized = true
          state = {
            status: 'idle',
            providerId: config.providerId,
            modelId: config.modelId,
            permissionMode: config.permissionMode
          }
        }
      ),
      isInitialized: vi.fn(async () => initialized),
      snapshot: vi.fn(async () => state),
      getGenerationSettings: vi.fn(async (): Promise<SessionGenerationSettings | null> => null),
      setPermissionMode: vi.fn(async (permissionMode: DeepChatSessionState['permissionMode']) => {
        if (state) state = { ...state, permissionMode }
      }),
      close: vi.fn(async () => {
        order.push(`close:${sessionId}`)
      })
    }
    runtimeSessions.set(sessionId, runtime)
    return runtime
  }

  const sessions = {
    update: vi.fn((sessionId: string, fields: Partial<SessionRecord>) => {
      const record = records.get(sessionId)
      if (record) records.set(sessionId, { ...record, ...fields })
    }),
    updateDisabledAgentTools: vi.fn(),
    create: vi.fn(
      (
        agentId: string,
        title: string,
        projectDir: string | null,
        options: {
          isDraft?: boolean
          disabledAgentTools?: string[]
          orchestrationPolicy?: SessionRecord['orchestrationPolicy']
          toolModeOverride?: SessionRecord['toolModeOverride']
          sessionKind?: SessionRecord['sessionKind']
          parentSessionId?: string | null
          subagentMeta?: SessionRecord['subagentMeta']
          metadata?: SessionRecord['metadata']
        } = {}
      ) => {
        const id = `session-${++sequence}`
        order.push(`create:${id}`)
        records.set(
          id,
          createRecord({
            id,
            agentId,
            title,
            projectDir,
            isDraft: options.isDraft ?? false,
            sessionKind: options.sessionKind ?? 'regular',
            parentSessionId: options.parentSessionId ?? null,
            subagentMeta: options.subagentMeta ?? null,
            orchestrationPolicy: options.orchestrationPolicy ?? 'explicit',
            toolModeOverride: options.toolModeOverride ?? null,
            metadata: options.metadata ?? null
          })
        )
        return id
      }
    ),
    get: vi.fn((sessionId: string) => records.get(sessionId) ?? null),
    getDisabledAgentTools: vi.fn((): string[] => []),
    list: vi.fn((filters?: { agentId?: string; projectDir?: string }) =>
      [...records.values()].filter((session) => {
        if (filters?.agentId && session.agentId !== filters.agentId) return false
        if (filters?.projectDir && session.projectDir !== filters.projectDir) return false
        return true
      })
    ),
    delete: vi.fn((sessionId: string) => {
      order.push(`delete:${sessionId}`)
      records.delete(sessionId)
    })
  }
  const hasAdmittedOrUnresolvedInput = vi.fn(() => false)
  const runtime = {
    resolveSession: vi.fn((sessionId: string) => getRuntime(sessionId))
  }
  const transcript = {
    hasMessages: vi.fn().mockResolvedValue(false),
    forkSessionFromMessage: vi.fn().mockResolvedValue(undefined)
  }
  const skills = { setActiveSkills: vi.fn().mockResolvedValue(undefined) }
  const assignmentPolicy = {
    resolveDraftAgent: vi.fn((agentId: string) => agentId),
    resolveCreateAssignment: vi.fn(
      async (input: {
        agentId: string
        providerId?: string
        modelId?: string
        projectDir?: string | null
        permissionMode?: DeepChatSessionState['permissionMode']
        generationSettings?: Partial<SessionGenerationSettings>
        disabledAgentTools?: string[]
        toolModeOverride?: ToolModeOverride
      }) => ({
        agentId: input.agentId,
        agentType: input.providerId === 'acp' ? ('acp' as const) : ('deepchat' as const),
        providerId: input.providerId ?? 'openai',
        modelId: input.modelId ?? 'model-1',
        projectDir: input.projectDir === undefined ? '/default' : input.projectDir,
        permissionMode: input.permissionMode ?? ('full_access' as const),
        generationSettings: input.generationSettings,
        disabledAgentTools: input.disabledAgentTools ?? [],
        toolModeOverride: input.providerId === 'acp' ? null : (input.toolModeOverride ?? null)
      })
    ),
    resolveAcpDraftAssignment: vi.fn(
      (agentId: string, permissionMode?: DeepChatSessionState['permissionMode']) => ({
        agentId: agentId.trim(),
        permissionMode: permissionMode ?? ('full_access' as const)
      })
    ),
    resolveSubagentAssignment: vi.fn(
      async (input: {
        agentId: string
        parentAgentId?: string | null
        targetAgentId?: string | null
        providerId: string
        modelId: string
        permissionMode?: DeepChatSessionState['permissionMode']
        generationSettings?: Partial<SessionGenerationSettings>
        disabledAgentTools?: string[]
        activeSkills?: string[]
      }) => ({
        agentId: input.agentId,
        targetAgentId: input.targetAgentId ?? null,
        providerId: input.providerId,
        modelId: input.modelId,
        permissionMode: input.permissionMode ?? 'full_access',
        generationSettings: input.generationSettings,
        disabledAgentTools: input.disabledAgentTools ?? [],
        activeSkills: input.activeSkills ?? []
      })
    )
  }
  const operationGate = new SessionAssignment({} as never)
  const workdir = {
    runWithSessionOperationGate: operationGate.runWithSessionOperationGate.bind(operationGate),
    assertAcpSessionHasWorkdir: vi.fn(),
    syncAcpSessionWorkdir: vi.fn(async (_providerId: string, sessionId: string) => {
      order.push(`sync:${sessionId}`)
    }),
    prepareDirectAcpSession: vi.fn().mockResolvedValue(undefined),
    clearCompatibilityAcpSession: vi.fn().mockResolvedValue(undefined)
  }
  const initialTurn = {
    startInitialTurn: vi.fn(() => {
      order.push('initial-turn')
    })
  }
  let activeDesktopSessionId: string | null = null
  const desktop = {
    bind: vi.fn((_webContentsId: number, sessionId: string) => {
      activeDesktopSessionId = sessionId
      order.push(`bind:${sessionId}`)
    }),
    unbind: vi.fn(() => {
      activeDesktopSessionId = null
    }),
    getActiveId: vi.fn(() => activeDesktopSessionId)
  }
  const projection = {
    notify: vi.fn((input: { reason?: string; sessionIds?: string[] }) => {
      order.push(`notify:${input.reason}:${input.sessionIds?.join(',')}`)
    }),
    materializeRequired: vi.fn(async (sessionId: string): Promise<SessionWithState> => {
      const record = records.get(sessionId)
      if (!record) throw new Error(`Session not found: ${sessionId}`)
      const state = (await getRuntime(sessionId).snapshot()) as DeepChatSessionState | null
      return {
        ...record,
        status: state?.status ?? 'idle',
        providerId: state?.providerId ?? 'openai',
        modelId: state?.modelId ?? 'model-1'
      }
    })
  }
  const deletion = { deleteSessionTree: vi.fn().mockResolvedValue([]) }
  const permissions = { cloneSessionPermissions: vi.fn() }
  const deletionGate = new SessionDeletionGate()
  const agentLifecycle = {
    runWithAgentOperation: vi.fn(
      async (_agentId: string, operation: () => Promise<unknown>) => await operation()
    ),
    runWithAgentDeletion: vi.fn(
      async (_agentId: string, deletion: () => Promise<unknown>) => await deletion()
    )
  }
  const rendererDestroyed = new Map<number, () => void>()
  const dependencies = {
    onRendererDestroyed: (webContentsId: number, callback: () => void) => {
      rendererDestroyed.set(webContentsId, callback)
      return () => rendererDestroyed.delete(webContentsId)
    },
    sessions,
    runtime,
    transcript,
    skills,
    assignmentPolicy,
    workdir,
    initialTurn,
    hasAdmittedOrUnresolvedInput,
    projection,
    desktop,
    deletion,
    deletionGate,
    permissions,
    agentLifecycle
  } as unknown as SessionLifecycleDependencies

  return {
    coordinator: new SessionLifecycle(dependencies),
    dependencies,
    rendererDestroyed,
    records,
    order,
    getRuntime,
    agentLifecycle,
    sessions,
    runtime,
    transcript,
    skills,
    assignmentPolicy,
    workdir,
    initialTurn,
    hasAdmittedOrUnresolvedInput,
    projection,
    desktop,
    deletion,
    deletionGate,
    permissions
  }
}

describe('SessionLifecycle', () => {
  it.each([null, '/repo'])(
    'reuses an unowned empty draft after a restart for project %s',
    async (projectDir) => {
      const harness = createHarness([
        createRecord({ id: 'accepted', isDraft: true, projectDir }),
        createRecord({ id: 'orphan', isDraft: true, projectDir })
      ])
      harness.transcript.hasMessages.mockImplementation(async (id: string) => id === 'accepted')
      expect(await harness.coordinator.createDraftSession('deepchat', projectDir, 42)).toBe(
        'orphan'
      )
      expect(harness.coordinator.ownsDraftSession('orphan', 42)).toBe(true)
      expect(await harness.coordinator.createDraftSession('deepchat', projectDir, 43)).not.toBe(
        'orphan'
      )
      expect(harness.records.has('accepted')).toBe(true)
      expect(harness.runtime.resolveSession).not.toHaveBeenCalled()
    }
  )

  it('rejects adoption and disposal from another renderer or agent', async () => {
    const harness = createHarness()
    const id = await harness.coordinator.createDraftSession('deepchat', '/repo', 42)
    for (const [agentId, owner] of [
      ['deepchat', 43],
      ['another-agent', 42]
    ] as const) {
      await expect(
        harness.coordinator.createSession({ agentId, draftSessionId: id, message: 'Review' }, owner)
      ).rejects.toThrow('Draft session is unavailable')
    }
    expect(await harness.coordinator.discardDraftSession(id, 43)).toBe(false)
    expect(harness.records.get(id)?.isDraft).toBe(true)
    expect(harness.deletion.deleteSessionTree).not.toHaveBeenCalled()
  })

  it.each(['initialization', 'submission'] as const)(
    'preserves an unused draft after failed %s and allows retry',
    async (stage) => {
      const harness = createHarness()
      const id = await harness.coordinator.createDraftSession('deepchat', '/repo', 42)
      const target =
        stage === 'initialization'
          ? harness.getRuntime(id).initialize
          : harness.initialTurn.startInitialTurn
      target.mockRejectedValueOnce(new Error('Failed'))
      const input = { agentId: 'deepchat', draftSessionId: id, message: 'Review' }
      await expect(harness.coordinator.createSession(input, 42)).rejects.toThrow('Failed')
      expect(harness.records.get(id)?.isDraft).toBe(true)
      expect(harness.deletion.deleteSessionTree).not.toHaveBeenCalled()
      expect(await harness.coordinator.createSession(input, 42)).toMatchObject({
        id,
        isDraft: false
      })
    }
  )

  it.each([false, true])(
    'returns the preserved session with an unprojected admitted or unresolved input (draft: %s)',
    async (adoptDraft) => {
      const harness = createHarness()
      const id = adoptDraft
        ? await harness.coordinator.createDraftSession('deepchat', '/repo', 42)
        : 'session-1'
      const error = new Error('Initial input outcome must be reconciled')
      harness.initialTurn.startInitialTurn.mockRejectedValueOnce(error)
      harness.hasAdmittedOrUnresolvedInput.mockReturnValueOnce(true)

      await expect(
        harness.coordinator.createSession(
          { agentId: 'deepchat', ...(adoptDraft ? { draftSessionId: id } : {}), message: 'Hi' },
          42
        )
      ).resolves.toMatchObject({ id, isDraft: false, title: 'Hi', initialTurnUnconfirmed: true })

      expect(harness.initialTurn.startInitialTurn).toHaveBeenCalledOnce()
      expect(harness.records.get(id)).toMatchObject({ isDraft: false, title: 'Hi' })
      expect(harness.hasAdmittedOrUnresolvedInput).toHaveBeenCalledWith(id)
      expect(logger.warn).toHaveBeenLastCalledWith(expect.any(String), { sessionId: id, error })
      expect(harness.desktop.unbind).not.toHaveBeenCalled()
      expect(harness.deletion.deleteSessionTree).not.toHaveBeenCalled()
      expect(harness.coordinator.ownsDraftSession(id, 42)).toBe(false)
    }
  )

  it('keeps ACP drafts and their browser ownership separate across renderers', async () => {
    const harness = createHarness([
      createRecord({ id: 'acp-draft', agentId: 'claude-acp', projectDir: '/repo', isDraft: true })
    ])
    const input = { agentId: 'claude-acp', projectDir: '/repo' }
    const [first, second] = await Promise.all([
      harness.coordinator.ensureAcpDraftSession(input, 42),
      harness.coordinator.ensureAcpDraftSession(input, 43)
    ])
    expect(first.session.id).not.toBe(second.session.id)
    expect(harness.coordinator.ownsDraftSession(first.session.id, 42)).toBe(true)
    expect(harness.coordinator.ownsDraftSession(second.session.id, 43)).toBe(true)
    expect(harness.coordinator.ownsDraftSession(first.session.id, 43)).toBe(false)
  })
  it.each(['regular', 'detached'] as const)(
    '%s creation returns persisted fields and assignment fallback without a snapshot',
    async (kind) => {
      const harness = createHarness()
      harness.getRuntime('session-1').snapshot.mockResolvedValue(null)
      const input = {
        agentId: 'deepchat',
        providerId: 'custom-provider',
        modelId: 'custom-model',
        orchestrationPolicy: 'proactive' as const,
        toolModeOverride: 'code' as const
      }
      const result =
        kind === 'regular'
          ? await harness.coordinator.createSession({ ...input, message: 'Hello' }, 42)
          : await harness.coordinator.createDetachedSession({ ...input, title: 'Hello' })

      expect(result).toMatchObject({
        title: 'Hello',
        createdAt: 100,
        updatedAt: 200,
        orchestrationPolicy: 'proactive',
        toolModeOverride: 'code',
        status: 'idle',
        providerId: 'custom-provider',
        modelId: 'custom-model'
      })
    }
  )

  it.each(['regular', 'detached'] as const)(
    '%s creation uses runtime assignment and ignores DeepChat policy for ACP',
    async (kind) => {
      const harness = createHarness()
      harness.getRuntime('session-1').snapshot.mockResolvedValue({
        status: 'generating',
        providerId: 'runtime-provider',
        modelId: 'runtime-model',
        permissionMode: 'default'
      } satisfies DeepChatSessionState)
      const input = {
        agentId: 'acp-agent',
        message: 'Hello',
        providerId: 'acp',
        orchestrationPolicy: 'proactive' as const,
        toolModeOverride: 'code' as const
      }
      const result =
        kind === 'regular'
          ? await harness.coordinator.createSession(input, 42)
          : await harness.coordinator.createDetachedSession(input)
      expect(result).toMatchObject({
        orchestrationPolicy: 'explicit',
        toolModeOverride: null,
        status: 'generating',
        providerId: 'runtime-provider',
        modelId: 'runtime-model'
      })
    }
  )

  it.each(['regular', 'detached'] as const)(
    '%s creation removes the row and runtime on initialization failure',
    async (kind) => {
      const harness = createHarness()
      const error = new Error('initialization failed')
      harness.getRuntime('session-1').initialize.mockRejectedValueOnce(error)
      const result =
        kind === 'regular'
          ? harness.coordinator.createSession({ agentId: 'deepchat', message: 'Hello' }, 42)
          : harness.coordinator.createDetachedSession({})
      await expect(result).rejects.toBe(error)
      expect(harness.records.has('session-1')).toBe(false)
      expect(harness.getRuntime('session-1').close).toHaveBeenCalledOnce()
      expect(harness.desktop.bind).not.toHaveBeenCalled()
      expect(harness.projection.notify).not.toHaveBeenCalled()
    }
  )

  it('persists proactive policy only for regular DeepChat sessions', async () => {
    const deepChatHarness = createHarness()

    await expect(
      deepChatHarness.coordinator.createSession(
        { agentId: 'deepchat', message: 'Hello', orchestrationPolicy: 'proactive' },
        42
      )
    ).resolves.toMatchObject({ orchestrationPolicy: 'proactive' })
    expect(deepChatHarness.sessions.create).toHaveBeenCalledWith(
      'deepchat',
      'Hello',
      '/default',
      expect.objectContaining({ orchestrationPolicy: 'proactive' })
    )

    const acpHarness = createHarness()
    acpHarness.assignmentPolicy.resolveCreateAssignment.mockResolvedValueOnce({
      agentId: 'kimi',
      agentType: 'acp',
      providerId: 'acp',
      modelId: 'kimi',
      projectDir: '/repo',
      permissionMode: 'full_access',
      disabledAgentTools: [],
      toolModeOverride: null
    })

    await expect(
      acpHarness.coordinator.createSession(
        { agentId: 'kimi', message: 'Hello', orchestrationPolicy: 'proactive' },
        42
      )
    ).resolves.toMatchObject({ orchestrationPolicy: 'explicit' })
    expect(acpHarness.sessions.create).toHaveBeenCalledWith(
      'kimi',
      'Hello',
      '/repo',
      expect.objectContaining({ orchestrationPolicy: 'explicit' })
    )
  })

  it.each(['messages already exist', 'message inspection fails'])(
    'returns the preserved session with an unconfirmed first turn when %s',
    async (reason) => {
      const harness = createHarness()
      const error = new Error('Initial turn failed')
      const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
      harness.initialTurn.startInitialTurn.mockRejectedValueOnce(error)
      if (reason === 'messages already exist') {
        harness.transcript.hasMessages.mockResolvedValueOnce(true)
      } else {
        harness.transcript.hasMessages.mockRejectedValueOnce(new Error('Storage unavailable'))
      }

      try {
        await expect(
          harness.coordinator.createSession({ agentId: 'deepchat', message: 'Hello' }, 42)
        ).resolves.toMatchObject({ id: 'session-1', initialTurnUnconfirmed: true })

        expect(harness.transcript.hasMessages).toHaveBeenCalledWith('session-1')
        expect(harness.deletion.deleteSessionTree).not.toHaveBeenCalled()
        expect(harness.desktop.unbind).not.toHaveBeenCalled()
        expect(harness.records.has('session-1')).toBe(true)
      } finally {
        warn.mockRestore()
      }
    }
  )

  it('deletes an empty new session when initial attachment preparation is cancelled', async () => {
    const harness = createHarness()
    const controller = new AbortController()
    let preparationStarted!: () => void
    const started = new Promise<void>((resolve) => {
      preparationStarted = resolve
    })
    harness.initialTurn.startInitialTurn.mockImplementationOnce(
      async (input: { signal?: AbortSignal }) => {
        preparationStarted()
        return await new Promise((_, reject) => {
          input.signal?.addEventListener(
            'abort',
            () => {
              const error = new Error('Cancelled')
              error.name = 'AbortError'
              reject(error)
            },
            { once: true }
          )
        })
      }
    )
    harness.deletion.deleteSessionTree.mockResolvedValueOnce(['session-1'])

    const creating = harness.coordinator.createSession(
      { agentId: 'deepchat', message: '', files: [{ name: 'scan.png' }] },
      42,
      { signal: controller.signal }
    )
    await started
    controller.abort()

    await expect(creating).rejects.toMatchObject({ name: 'AbortError' })
    expect(harness.transcript.hasMessages).toHaveBeenCalledWith('session-1')
    expect(harness.desktop.unbind).toHaveBeenCalledWith(42)
    expect(harness.deletion.deleteSessionTree).toHaveBeenCalledWith('session-1')
    expect(harness.projection.notify).toHaveBeenCalledWith({
      sessionIds: ['session-1'],
      reason: 'deleted'
    })
  })

  it('reuses an empty ACP draft and synchronizes changed permission state', async () => {
    const draft = createRecord({
      id: 'draft-1',
      agentId: 'acp-coder',
      title: 'New Chat',
      projectDir: '/repo',
      isDraft: true
    })
    const harness = createHarness([draft])
    const runtime = harness.getRuntime('draft-1')
    runtime.isInitialized.mockResolvedValue(true)
    runtime.snapshot.mockResolvedValue({
      status: 'idle',
      providerId: 'acp',
      modelId: 'acp-coder',
      permissionMode: 'default'
    })

    await expect(
      harness.coordinator.ensureAcpDraftSession({
        agentId: 'acp-coder',
        projectDir: '/repo',
        permissionMode: 'full_access'
      })
    ).resolves.toMatchObject({
      status: 'ready',
      session: { id: 'draft-1', isDraft: true, providerId: 'acp' }
    })

    expect(harness.sessions.create).not.toHaveBeenCalled()
    expect(runtime.setPermissionMode).toHaveBeenCalledWith('full_access')
    expect(harness.workdir.syncAcpSessionWorkdir).toHaveBeenCalledWith(
      'acp',
      'draft-1',
      'acp-coder',
      '/repo'
    )
    expect(harness.workdir.prepareDirectAcpSession).toHaveBeenCalledWith('draft-1')
    expect(harness.projection.notify).toHaveBeenCalledWith({
      sessionIds: ['draft-1'],
      reason: 'updated'
    })
  })

  it.each([undefined, 4096])(
    'forks reasoning overrides explicitly, including absent effort (%s)',
    async (budget) => {
      const harness = createHarness([createRecord({ id: 'source', title: 'Source' })])
      const sourceRuntime = harness.getRuntime('source')
      sourceRuntime.snapshot.mockResolvedValue({
        status: 'idle',
        providerId: 'dashscope',
        modelId: 'qwen3.8-max',
        permissionMode: 'default'
      })
      const settings = {
        systemPrompt: 'Keep this',
        temperature: 0.2,
        contextLength: 32000,
        maxTokens: 2048,
        timeout: 60000,
        ...(budget === undefined ? {} : { thinkingBudget: budget })
      }
      sourceRuntime.getGenerationSettings.mockResolvedValue(settings)

      await harness.coordinator.forkSession('source', 'message-1')

      const config = harness.getRuntime('session-1').initialize.mock.calls[0][0]
      expect(config.generationSettings).toStrictEqual({
        ...settings,
        thinkingBudget: budget,
        reasoningEffort: undefined
      })
      expect(sourceRuntime.getGenerationSettings).toHaveBeenCalledOnce()
      expect(settings).not.toHaveProperty('reasoningEffort')
    }
  )

  it('preserves untouched reasoning-effort inheritance and explicit reset across forks', async () => {
    const database = dimDatabase()
    try {
      const providerId = 'groq'
      const modelId = 'openai/gpt-oss-20b'
      const provider: LLM_PROVIDER = {
        id: providerId,
        name: 'Groq',
        apiType: 'groq',
        baseUrl: 'https://api.groq.com/openai/v1',
        apiKey: 'fixture-key',
        enable: true
      }
      const modelConfig = {
        contextLength: 131072,
        maxTokens: 65536,
        timeout: 60000,
        temperature: 0.7,
        topP: 0.9,
        functionCall: true,
        vision: false,
        reasoning: true
      } as ModelConfig
      const settingsPort = {
        getProviderById: (id: string) => (id === providerId ? provider : undefined),
        getModelStatus: () => true,
        getModelConfig: () => modelConfig,
        getProviderModelRouteMetadata: () => undefined,
        getCapabilitySnapshot: () =>
          ({
            supportsAudioInput: false,
            supportsReasoning: true,
            supportsReasoningEffort: true,
            identity: { providerId },
            mediaSettings: { image: false, video: false },
            requestPolicy: {
              temperature: { mode: 'passthrough' },
              topP: { mode: 'passthrough' },
              reasoning: { mode: 'passthrough' }
            },
            thinkingBudgetRange: {},
            reasoningEffortDefault: undefined,
            reasoningPortrait: {
              mode: 'effort',
              supported: true,
              defaultEnabled: true,
              effortOptions: ['low', 'medium', 'high']
            }
          }) as ReturnType<ProviderSettingsPort['getCapabilitySnapshot']>
      }
      const controlsCall = vi.fn(async (operation: string) => {
        if (operation === 'agent') return { agentId: 'fixture-agent' }
        if (operation === 'native_settings') return { providerId, modelId }
        if (operation === 'permission') {
          return {
            version: 1,
            policy: { preset: 'workspace-write', allowedTools: [], disallowedTools: [] }
          }
        }
        return { outcome: 'applied' }
      })
      const catalog = new DimModelCatalog({
        settings: settingsPort,
        models: { configure: vi.fn(async () => ({ providerId, modelId })) },
        grants: database.data.dimProviderGrantsTable,
        credential: async () => provider.apiKey
      })
      const state = new DesktopSessionState({
        database: database.data,
        providerSettings: settingsPort,
        promptSettings: { getDefaultSystemPrompt: async () => 'fixture prompt' }
      })
      const sessionSettings = new DimSessionSettings({
        state,
        database: database.data,
        profiles: { ensure: vi.fn(async () => 'fixture-agent') } as never,
        models: catalog,
        controls: { call: controlsCall } as never,
        identity: async () => ({ name: 'Fixture', description: '', cwd: '/repo' }),
        configurationChanged: async () => {}
      })

      const harness = createHarness([
        createRecord({ id: 'untouched-source', title: 'Untouched' }),
        createRecord({ id: 'reset-source', title: 'Reset' })
      ])
      const lifecycle = new SessionLifecycle({
        ...(harness.dependencies as SessionLifecycleDependencies),
        runtime: {
          resolveSession: (sessionId) => ({
            kind: 'deepchat',
            initialize: (config) => sessionSettings.initSession(sessionId, config),
            isInitialized: async () => (await state.getSessionState(sessionId)) !== null,
            snapshot: () => state.getSessionState(sessionId),
            getGenerationSettings: () => sessionSettings.getGenerationSettings(sessionId),
            getForkGenerationSettings: () => sessionSettings.getForkGenerationSettings(sessionId),
            setPermissionMode: (mode) => sessionSettings.setPermissionMode(sessionId, mode),
            close: () => state.destroySession(sessionId)
          })
        }
      })

      const persistedEffort = (sessionId: string) =>
        database.sqlite
          .prepare('SELECT reasoning_effort AS value FROM deepchat_sessions WHERE id = ?')
          .get(sessionId)?.value

      const latestConfigureConfig = () => {
        const call = [...controlsCall.mock.calls]
          .reverse()
          .find(([operation]) => operation === 'native_configure')
        expect(call).toBeDefined()
        return (call![2] as { config: Record<string, unknown> }).config
      }

      // Start both chats while Groq openai/gpt-oss-20b reasoning effort is unset.
      await sessionSettings.initSession('untouched-source', { providerId, modelId })
      await sessionSettings.initSession('reset-source', { providerId, modelId })
      await sessionSettings.updateGenerationSettings('reset-source', {
        reasoningEffort: undefined
      })
      expect(persistedEffort('untouched-source')).toBeNull()
      expect(persistedEffort('reset-source')).toBe(PERSISTED_REASONING_EFFORT_RESET)

      // Fork once from the untouched chat and once from the explicitly reset chat.
      const untouchedFork = await lifecycle.forkSession('untouched-source', 'message-1')
      const resetFork = await lifecycle.forkSession('reset-source', 'message-1')
      expect(persistedEffort(untouchedFork.id)).toBeNull()
      expect(persistedEffort(resetFork.id)).toBe(PERSISTED_REASONING_EFFORT_RESET)

      // Chained forks also preserve the distinction before model settings change.
      const untouchedSecondFork = await lifecycle.forkSession(untouchedFork.id, 'message-1')
      const resetSecondFork = await lifecycle.forkSession(resetFork.id, 'message-1')
      expect(persistedEffort(untouchedSecondFork.id)).toBeNull()
      expect(persistedEffort(resetSecondFork.id)).toBe(PERSISTED_REASONING_EFFORT_RESET)

      // Save High in model settings, then reopen originals and forks.
      modelConfig.reasoningEffort = 'high'

      for (const sessionId of ['untouched-source', untouchedFork.id, untouchedSecondFork.id]) {
        expect((await sessionSettings.getGenerationSettings(sessionId))?.reasoningEffort).toBe(
          'high'
        )
        const binding = database.data.dimSessionBindingsTable.bind(sessionId, `native-${sessionId}`)
        await sessionSettings.prepare(binding)
        expect(latestConfigureConfig()).toMatchObject({ reasoning: { effort: 'high' } })
      }

      for (const sessionId of ['reset-source', resetFork.id, resetSecondFork.id]) {
        expect(
          (await sessionSettings.getGenerationSettings(sessionId))?.reasoningEffort
        ).toBeUndefined()
        const binding = database.data.dimSessionBindingsTable.bind(sessionId, `native-${sessionId}`)
        await sessionSettings.prepare(binding)
        expect(latestConfigureConfig()).not.toHaveProperty('reasoning')
      }
    } finally {
      database.sqlite.close()
    }
  })
})
