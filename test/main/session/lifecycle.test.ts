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
import { AcpAuthenticationRequiredError } from '@/agent/acp/runtime/acpAuthentication'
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

  it('preserves a promoted draft and its accepted message when the initial turn throws', async () => {
    const harness = createHarness()
    const id = await harness.coordinator.createDraftSession('deepchat', null, 42)
    const failure = new Error('Aborted after acceptance')
    harness.initialTurn.startInitialTurn.mockImplementationOnce(async () => {
      harness.transcript.hasMessages.mockResolvedValue(true)
      throw failure
    })
    await expect(
      harness.coordinator.createSession(
        { agentId: 'deepchat', draftSessionId: id, message: 'Review' },
        42
      )
    ).resolves.toMatchObject({ id, isDraft: false, initialTurnUnconfirmed: true })
    expect(harness.records.get(id)?.isDraft).toBe(false)
    expect(harness.coordinator.ownsDraftSession(id, 42)).toBe(false)
    expect(await harness.coordinator.discardDraftSession(id, 42)).toBe(false)
    expect(harness.deletion.deleteSessionTree).not.toHaveBeenCalled()
  })
  it('allocates an owned hidden draft without resolving a model or initializing a runtime', async () => {
    const harness = createHarness()
    const id = await harness.coordinator.createDraftSession('deepchat', null, 42)
    expect(harness.records.get(id)).toMatchObject({ isDraft: true, projectDir: null })
    expect(harness.runtime.resolveSession).not.toHaveBeenCalled()
    expect(harness.assignmentPolicy.resolveCreateAssignment).not.toHaveBeenCalled()
    expect(harness.desktop.bind).not.toHaveBeenCalled()
    expect(harness.coordinator.ownsDraftSession(id, 42)).toBe(true)
    expect(harness.coordinator.ownsDraftSession(id, 43)).toBe(false)
  })

  it('adopts the same draft identity using the current submission settings', async () => {
    const harness = createHarness()
    const id = await harness.coordinator.createDraftSession('deepchat', '/old', 42)
    const result = await harness.coordinator.createSession(
      {
        agentId: 'deepchat',
        draftSessionId: id,
        message: 'Review the project',
        projectDir: '/new',
        providerId: 'test-provider',
        modelId: 'current-model',
        permissionMode: 'default',
        disabledAgentTools: ['execute'],
        toolModeOverride: 'agent',
        generationSettings: { temperature: 0.4 }
      },
      42
    )
    expect(result).toMatchObject({
      id,
      isDraft: false,
      projectDir: '/new',
      title: 'Review the project'
    })
    expect(harness.sessions.create).toHaveBeenCalledTimes(1)
    expect(harness.getRuntime(id).initialize).toHaveBeenCalledWith(
      expect.objectContaining({
        providerId: 'test-provider',
        modelId: 'current-model',
        permissionMode: 'default',
        generationSettings: { temperature: 0.4 }
      })
    )
    expect(harness.sessions.updateDisabledAgentTools).toHaveBeenCalledWith(id, ['execute'])
    expect(harness.initialTurn.startInitialTurn).toHaveBeenCalledWith(
      expect.objectContaining({ sessionId: id })
    )
    expect(await harness.coordinator.discardDraftSession(id, 42)).toBe(false)
    expect(harness.deletion.deleteSessionTree).not.toHaveBeenCalled()
  })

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

  it('serializes disposal behind adoption and preserves accepted sessions', async () => {
    const harness = createHarness()
    const id = await harness.coordinator.createDraftSession('deepchat', '/repo', 42)
    let resume!: () => void
    harness.getRuntime(id).initialize.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          resume = resolve
        })
    )
    const creation = harness.coordinator.createSession(
      { agentId: 'deepchat', draftSessionId: id, message: 'Review' },
      42
    )
    await vi.waitFor(() => expect(resume).toBeTypeOf('function'))
    const disposal = harness.coordinator.discardDraftSession(id, 42)
    resume()
    expect(await creation).toMatchObject({ id, isDraft: false })
    expect(await disposal).toBe(false)
    expect(harness.deletion.deleteSessionTree).not.toHaveBeenCalled()
  })

  it('disposes an unused draft when its renderer is destroyed', async () => {
    const harness = createHarness()
    const id = await harness.coordinator.createDraftSession('deepchat', null, 42)
    harness.deletion.deleteSessionTree.mockImplementationOnce(async () => {
      harness.records.delete(id)
      return [id]
    })
    harness.rendererDestroyed.get(42)!()
    await vi.waitFor(() => expect(harness.records.has(id)).toBe(false))
    expect(harness.coordinator.ownsDraftSession(id, 42)).toBe(false)
  })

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

  it('gates session creation with the resolved canonical agent id', async () => {
    const harness = createHarness()
    harness.assignmentPolicy.resolveCreateAssignment.mockResolvedValueOnce({
      agentId: 'kimi',
      agentType: 'acp',
      providerId: 'acp',
      modelId: 'kimi',
      projectDir: '/repo',
      permissionMode: 'full_access',
      disabledAgentTools: []
    })

    await harness.coordinator.createSession({ agentId: 'kimi-cli', message: 'Hello' }, 42)

    expect(harness.agentLifecycle.runWithAgentOperation).toHaveBeenCalledWith(
      'kimi',
      expect.any(Function)
    )
    expect(harness.assignmentPolicy.resolveCreateAssignment).toHaveBeenCalledOnce()
  })

  it('gates detached session creation with the resolved canonical agent id', async () => {
    const harness = createHarness()
    harness.assignmentPolicy.resolveCreateAssignment.mockResolvedValueOnce({
      agentId: 'kimi',
      agentType: 'acp',
      providerId: 'acp',
      modelId: 'kimi',
      projectDir: '/repo',
      permissionMode: 'full_access',
      disabledAgentTools: []
    })

    await harness.coordinator.createDetachedSession({ agentId: 'kimi-cli' })

    expect(harness.agentLifecycle.runWithAgentOperation).toHaveBeenCalledWith(
      'kimi',
      expect.any(Function)
    )
    expect(harness.assignmentPolicy.resolveCreateAssignment).toHaveBeenCalledOnce()
  })

  it('gates subagent creation with the resolved canonical agent id', async () => {
    const harness = createHarness()
    harness.assignmentPolicy.resolveSubagentAssignment.mockResolvedValueOnce({
      agentId: 'kimi',
      targetAgentId: 'kimi',
      providerId: 'acp',
      modelId: 'kimi',
      permissionMode: 'full_access',
      disabledAgentTools: [],
      activeSkills: []
    })

    await harness.coordinator.createSubagentSession({
      parentSessionId: 'parent',
      agentId: 'kimi-cli',
      slotId: 'worker',
      displayName: 'Worker',
      providerId: 'acp',
      modelId: 'kimi'
    })

    expect(harness.agentLifecycle.runWithAgentOperation).toHaveBeenCalledWith(
      'kimi',
      expect.any(Function)
    )
    expect(harness.assignmentPolicy.resolveSubagentAssignment).toHaveBeenCalledOnce()
  })

  it('rejects subagent creation after its parent enters deletion', async () => {
    const harness = createHarness()
    let releaseDeletion!: () => void
    let deletionEntered!: () => void
    const entered = new Promise<void>((resolve) => {
      deletionEntered = resolve
    })
    const deletion = harness.deletionGate.runWithSessionDeletion(
      'parent',
      async () =>
        await new Promise<void>((resolve) => {
          releaseDeletion = resolve
          deletionEntered()
        })
    )
    await entered

    await expect(
      harness.coordinator.createSubagentSession({
        parentSessionId: 'parent',
        agentId: 'deepchat',
        slotId: 'reviewer',
        displayName: 'Late child',
        providerId: 'openai',
        modelId: 'model-1',
        permissionMode: 'default'
      })
    ).rejects.toThrow('Session is being deleted: parent')
    expect(harness.sessions.create).not.toHaveBeenCalled()

    releaseDeletion()
    await deletion
  })

  it('rejects subagent creation when its parent has already been deleted', async () => {
    const harness = createHarness()
    harness.records.delete('parent')

    await expect(
      harness.coordinator.createSubagentSession({
        parentSessionId: 'parent',
        agentId: 'deepchat',
        slotId: 'reviewer',
        displayName: 'Orphan child',
        providerId: 'openai',
        modelId: 'model-1',
        permissionMode: 'default'
      })
    ).rejects.toThrow('Subagent parent Session does not exist: parent')
    expect(harness.sessions.create).not.toHaveBeenCalled()
  })

  it('persists live delegation identity before runtime initialization', async () => {
    const harness = createHarness()

    await harness.coordinator.createSubagentSession({
      parentSessionId: 'parent',
      agentId: 'deepchat',
      slotId: 'reviewer',
      displayName: 'Live child',
      providerId: 'openai',
      modelId: 'model-1',
      permissionMode: 'default',
      liveDelegationContext: { delegationId: 'delegation-1' }
    })

    expect(harness.sessions.create).toHaveBeenCalledWith(
      'deepchat',
      'Live child',
      null,
      expect.objectContaining({
        sessionKind: 'subagent',
        parentSessionId: 'parent',
        orchestrationPolicy: 'explicit',
        subagentMeta: expect.objectContaining({
          liveDelegation: { delegationId: 'delegation-1' }
        })
      })
    )
  })

  it('initializes before publication and awaits initial-turn preflight', async () => {
    const harness = createHarness()
    harness.initialTurn.startInitialTurn.mockImplementation(async () => {
      harness.order.push('initial-turn')
      return {
        requestId: null,
        messageId: null,
        attachmentPreparation: { status: 'ready', issues: [], suggestedActions: [] }
      }
    })

    await expect(
      harness.coordinator.createSession(
        {
          agentId: 'deepchat',
          message: 'Hello',
          projectDir: null,
          search: true,
          activeSkills: ['review']
        },
        42
      )
    ).resolves.toMatchObject({
      id: 'session-1',
      title: 'Hello',
      projectDir: null,
      providerId: 'openai',
      modelId: 'model-1'
    })

    expect(harness.assignmentPolicy.resolveCreateAssignment).toHaveBeenCalledWith(
      expect.objectContaining({ projectDir: null, preserveExplicitNullProjectDir: true })
    )
    expect(harness.order).toEqual([
      'create:session-1',
      'initialize:session-1',
      'sync:session-1',
      'bind:session-1',
      'notify:created:session-1',
      'initial-turn'
    ])
    expect(harness.desktop.bind).toHaveBeenCalledWith(42, 'session-1')
    expect(harness.initialTurn.startInitialTurn).toHaveBeenCalledWith({
      sessionId: 'session-1',
      content: { text: 'Hello', files: [], search: true, activeSkills: ['review'] },
      projectDir: null,
      initialTitle: 'Hello',
      fallbackProviderId: 'openai',
      fallbackModelId: 'model-1'
    })
    expect(harness.skills.setActiveSkills).not.toHaveBeenCalled()
  })

  it('cleans up an empty new session when its first text is rejected before admission', async () => {
    const harness = createHarness()
    const error = new Error('Model unavailable')
    harness.initialTurn.startInitialTurn.mockRejectedValueOnce(error)
    harness.deletion.deleteSessionTree.mockImplementationOnce(async (sessionId) => {
      harness.sessions.delete(sessionId)
      return [sessionId]
    })

    await expect(
      harness.coordinator.createSession({ agentId: 'deepchat', message: 'Hi' }, 42)
    ).rejects.toBe(error)

    expect(harness.hasAdmittedOrUnresolvedInput).toHaveBeenCalledWith('session-1')
    expect(harness.desktop.unbind).toHaveBeenCalledWith(42)
    expect(harness.records.has('session-1')).toBe(false)
  })

  it('cleans up an empty ACP session when its initial reference input is rejected', async () => {
    const harness = createHarness()
    const error = new Error('Session references are unavailable for ACP sessions.')
    harness.initialTurn.startInitialTurn.mockRejectedValueOnce(error)
    harness.deletion.deleteSessionTree.mockImplementationOnce(async (sessionId) => {
      harness.sessions.delete(sessionId)
      return [sessionId]
    })

    await expect(
      harness.coordinator.createSession(
        {
          agentId: 'acp-coder',
          providerId: 'acp',
          message: '',
          inlineItems: [
            {
              type: 'session',
              offset: 0,
              sessionId: 'source',
              title: 'Source',
              projectDir: '/repo',
              tapeIncarnationId: 'source-tape'
            }
          ]
        },
        42
      )
    ).rejects.toBe(error)

    expect(harness.initialTurn.startInitialTurn).toHaveBeenCalledOnce()
    expect(harness.transcript.hasMessages).toHaveBeenCalledWith('session-1')
    expect(harness.desktop.unbind).toHaveBeenCalledWith(42)
    expect(harness.deletion.deleteSessionTree).toHaveBeenCalledWith('session-1')
    expect(harness.records.has('session-1')).toBe(false)
    expect(harness.records.has('parent')).toBe(true)
    expect(harness.projection.notify).toHaveBeenLastCalledWith({
      sessionIds: ['session-1'],
      reason: 'deleted'
    })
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

  it('returns the preserved session when cancelled after its user fact exists', async () => {
    const harness = createHarness()
    const controller = new AbortController()
    harness.transcript.hasMessages.mockResolvedValueOnce(true)
    harness.initialTurn.startInitialTurn.mockImplementationOnce(async () => {
      controller.abort()
      controller.signal.throwIfAborted()
    })

    await expect(
      harness.coordinator.createSession(
        { agentId: 'deepchat', message: '', files: [{ name: 'scan.png' }] },
        42,
        { signal: controller.signal }
      )
    ).resolves.toMatchObject({ id: 'session-1', initialTurnUnconfirmed: true })

    expect(harness.deletion.deleteSessionTree).not.toHaveBeenCalled()
    expect(harness.desktop.unbind).not.toHaveBeenCalled()
  })

  it('preserves the initialization error after rollback cleanup failures', async () => {
    const harness = createHarness()
    const initializationError = new Error('workdir failed')
    const clearError = new Error('compatibility cleanup failed')
    const closeError = new Error('runtime close failed')
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    harness.assignmentPolicy.resolveCreateAssignment.mockResolvedValueOnce({
      agentId: 'deepchat',
      agentType: 'acp',
      providerId: 'acp',
      modelId: 'acp-coder',
      projectDir: '/repo',
      permissionMode: 'full_access',
      disabledAgentTools: []
    })
    harness.workdir.syncAcpSessionWorkdir.mockRejectedValueOnce(initializationError)
    harness.workdir.clearCompatibilityAcpSession.mockRejectedValueOnce(clearError)
    harness.getRuntime('session-1').close.mockRejectedValueOnce(closeError)

    await expect(
      harness.coordinator.createSession({ agentId: 'deepchat', message: 'Hello ACP' }, 1)
    ).rejects.toBe(initializationError)

    expect(harness.workdir.clearCompatibilityAcpSession).toHaveBeenCalledWith('session-1')
    expect(harness.getRuntime('session-1').close).toHaveBeenCalledOnce()
    expect(harness.sessions.delete).toHaveBeenCalledWith('session-1')
    expect(harness.records.has('session-1')).toBe(false)
    expect(harness.desktop.bind).not.toHaveBeenCalled()
    expect(harness.projection.notify).not.toHaveBeenCalled()
    expect(warn).toHaveBeenCalledTimes(2)
    warn.mockRestore()
  })

  it('deletes the failed create row when cleanup cannot resolve its runtime', async () => {
    const harness = createHarness()
    const initializationError = new Error('workdir failed')
    const cleanupError = new Error('cleanup resolve failed')
    const failedRuntime = harness.getRuntime('session-1')
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    harness.workdir.syncAcpSessionWorkdir.mockRejectedValueOnce(initializationError)
    harness.runtime.resolveSession
      .mockImplementationOnce(() => failedRuntime)
      .mockImplementationOnce(() => {
        throw cleanupError
      })

    await expect(
      harness.coordinator.createSession({ agentId: 'deepchat', message: 'Hello' }, 1)
    ).rejects.toBe(initializationError)

    expect(failedRuntime.close).not.toHaveBeenCalled()
    expect(harness.sessions.delete).toHaveBeenCalledExactlyOnceWith('session-1')
    expect(harness.records.has('session-1')).toBe(false)
    expect(warn).toHaveBeenCalledWith(
      '[SessionLifecycle] Failed to cleanup session runtime after initialization error session-1:',
      cleanupError
    )
    warn.mockRestore()
  })

  it('creates detached sessions without binding a window or starting a turn', async () => {
    const harness = createHarness()
    const metadata = {
      source: 'cron_job' as const,
      cronJobId: 'cron-1',
      cronJobRunId: 'run-1',
      scheduledAt: 100
    }

    await expect(
      harness.coordinator.createDetachedSession({
        title: ' Cron run ',
        projectDir: '/cron',
        activeSkills: ['report'],
        metadata
      })
    ).resolves.toMatchObject({ id: 'session-1', title: 'Cron run', metadata })

    expect(harness.assignmentPolicy.resolveCreateAssignment).toHaveBeenCalledWith(
      expect.objectContaining({ projectDir: '/cron', preserveExplicitNullProjectDir: false })
    )
    expect(harness.sessions.create).toHaveBeenCalledWith(
      'deepchat',
      'Cron run',
      '/cron',
      expect.objectContaining({ metadata })
    )
    expect(harness.skills.setActiveSkills).toHaveBeenCalledWith('session-1', ['report'])
    expect(harness.projection.notify).toHaveBeenCalledWith({
      sessionIds: ['session-1'],
      reason: 'created'
    })
    expect(harness.desktop.bind).not.toHaveBeenCalled()
    expect(harness.initialTurn.startInitialTurn).not.toHaveBeenCalled()
  })

  it('retries subagent initialization once with a fresh row and publishes only success', async () => {
    const harness = createHarness()
    const cleanupError = new Error('cleanup resolve failed')
    const failedRuntime = harness.getRuntime('session-1')
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    harness.assignmentPolicy.resolveSubagentAssignment.mockResolvedValueOnce({
      agentId: 'acp-reviewer',
      targetAgentId: 'acp-reviewer',
      providerId: 'acp',
      modelId: 'acp-reviewer',
      generationSettings: { systemPrompt: '' },
      disabledAgentTools: [],
      activeSkills: ['review']
    })
    harness.workdir.syncAcpSessionWorkdir
      .mockRejectedValueOnce(new Error('warmup failed'))
      .mockResolvedValueOnce(undefined)
    harness.runtime.resolveSession
      .mockImplementationOnce(() => failedRuntime)
      .mockImplementationOnce(() => {
        throw cleanupError
      })
      .mockImplementation((sessionId: string) => harness.getRuntime(sessionId))

    await expect(
      harness.coordinator.createSubagentSession({
        parentSessionId: 'parent',
        agentId: 'acp-reviewer',
        slotId: 'reviewer',
        displayName: 'Reviewer',
        targetAgentId: 'acp-reviewer',
        projectDir: '/repo',
        providerId: 'openai',
        modelId: 'model-1',
        permissionMode: 'full_access'
      })
    ).resolves.toMatchObject({ id: 'session-2', sessionKind: 'subagent' })

    expect(harness.sessions.create).toHaveBeenCalledTimes(2)
    expect(failedRuntime.close).not.toHaveBeenCalled()
    expect(harness.sessions.delete).toHaveBeenCalledWith('session-1')
    expect(harness.records.has('session-1')).toBe(false)
    expect(harness.records.has('session-2')).toBe(true)
    expect(harness.skills.setActiveSkills).toHaveBeenCalledExactlyOnceWith('session-2', ['review'])
    expect(harness.projection.materializeRequired).toHaveBeenCalledExactlyOnceWith('session-2')
    expect(harness.projection.notify).toHaveBeenCalledExactlyOnceWith({
      sessionIds: ['session-2'],
      reason: 'created'
    })
    expect(warn).toHaveBeenCalledWith(
      '[SessionLifecycle] Failed to cleanup session runtime after initialization error session-1:',
      cleanupError
    )
    expect(warn).toHaveBeenCalledTimes(2)
    warn.mockRestore()
  })

  it('inherits approvals only for self-target subagents', async () => {
    const harness = createHarness()

    await harness.coordinator.createSubagentSession({
      parentSessionId: 'parent',
      parentAgentId: 'deepchat',
      agentId: 'deepchat',
      slotId: 'self',
      displayName: 'Self child',
      targetAgentId: 'deepchat',
      projectDir: '/repo',
      providerId: 'openai',
      modelId: 'model-1',
      permissionMode: 'default'
    })

    expect(harness.permissions.cloneSessionPermissions).toHaveBeenCalledExactlyOnceWith(
      'parent',
      'session-1'
    )

    await harness.coordinator.createSubagentSession({
      parentSessionId: 'parent',
      parentAgentId: 'deepchat',
      agentId: 'reviewer',
      slotId: 'reviewer',
      displayName: 'Reviewer',
      targetAgentId: 'reviewer',
      projectDir: '/repo',
      providerId: 'openai',
      modelId: 'model-1',
      permissionMode: 'default'
    })

    expect(harness.permissions.cloneSessionPermissions).toHaveBeenCalledTimes(1)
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

  it('does not reuse a draft when transcript inspection fails', async () => {
    const harness = createHarness([
      createRecord({
        id: 'draft-1',
        agentId: 'acp-coder',
        projectDir: '/repo',
        isDraft: true
      })
    ])
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    harness.transcript.hasMessages.mockRejectedValueOnce(new Error('transcript failed'))

    await expect(
      harness.coordinator.ensureAcpDraftSession({
        agentId: 'acp-coder',
        projectDir: '/repo'
      })
    ).resolves.toMatchObject({
      status: 'ready',
      session: { id: 'session-1', isDraft: true }
    })

    expect(harness.sessions.create).toHaveBeenCalledOnce()
    expect(harness.workdir.prepareDirectAcpSession).toHaveBeenCalledWith('session-1')
    expect(harness.projection.notify).toHaveBeenCalledWith({
      sessionIds: ['session-1'],
      reason: 'created'
    })
    expect(warn).toHaveBeenCalledOnce()
    warn.mockRestore()
  })

  it('preserves a reusable local draft when ACP preparation requires authentication', async () => {
    const harness = createHarness()
    const challenge = {
      id: 'challenge-1',
      agentId: 'acp-coder',
      agentName: 'ACP Coder',
      workdir: '/repo',
      methods: [{ id: 'browser-login', name: 'Browser login', type: 'terminal' as const }],
      origin: 'draft_session' as const,
      sessionId: 'session-1'
    }
    harness.workdir.prepareDirectAcpSession.mockRejectedValueOnce(
      new AcpAuthenticationRequiredError(challenge)
    )

    await expect(
      harness.coordinator.ensureAcpDraftSession({
        agentId: 'acp-coder',
        projectDir: '/repo'
      })
    ).resolves.toMatchObject({
      status: 'auth_required',
      session: { id: 'session-1', isDraft: true },
      challenge: { id: 'challenge-1' }
    })

    expect(harness.sessions.delete).not.toHaveBeenCalled()
    expect(harness.projection.notify).toHaveBeenCalledWith({
      sessionIds: ['session-1'],
      reason: 'created'
    })
  })

  it('deletes a failed fork row and preserves the transcript error when close fails', async () => {
    const harness = createHarness([createRecord({ id: 'source', title: 'Source' })])
    const sourceRuntime = harness.getRuntime('source')
    sourceRuntime.snapshot.mockResolvedValue({
      status: 'idle',
      providerId: 'openai',
      modelId: 'model-1',
      permissionMode: 'default'
    })
    sourceRuntime.getGenerationSettings.mockResolvedValue({
      systemPrompt: 'Keep this',
      temperature: 0.2,
      contextLength: 32000,
      maxTokens: 2048,
      timeout: 60
    })
    const forkError = new Error('fork transcript failed')
    const closeError = new Error('fork runtime close failed')
    harness.transcript.forkSessionFromMessage.mockRejectedValueOnce(forkError)
    harness.getRuntime('session-1').close.mockRejectedValueOnce(closeError)
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)

    await expect(harness.coordinator.forkSession('source', 'message-1')).rejects.toBe(forkError)

    expect(harness.transcript.forkSessionFromMessage).toHaveBeenCalledWith(
      'source',
      'session-1',
      'message-1'
    )
    expect(harness.getRuntime('session-1').close).toHaveBeenCalledOnce()
    expect(harness.sessions.delete).toHaveBeenCalledWith('session-1')
    expect(harness.getRuntime('session-1').close.mock.invocationCallOrder[0]).toBeLessThan(
      harness.sessions.delete.mock.invocationCallOrder[0]
    )
    expect(harness.records.has('session-1')).toBe(false)
    expect(harness.projection.notify).not.toHaveBeenCalled()
    expect(warn).toHaveBeenCalledWith(
      '[SessionLifecycle] Failed to cleanup forked session runtime session-1:',
      closeError
    )
    warn.mockRestore()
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

  it('preserves orchestration policy and disabled Agent tools when forking a session', async () => {
    const harness = createHarness([
      createRecord({ id: 'source', title: 'Source', orchestrationPolicy: 'proactive' })
    ])
    harness.getRuntime('source').snapshot.mockResolvedValue({
      status: 'idle',
      providerId: 'openai',
      modelId: 'model-1',
      permissionMode: 'default'
    })
    harness.sessions.getDisabledAgentTools.mockReturnValue(['cronjob', 'custom-tool'])

    await harness.coordinator.forkSession('source', 'message-1')

    expect(harness.sessions.getDisabledAgentTools).toHaveBeenCalledWith('source')
    expect(harness.sessions.create).toHaveBeenCalledWith('deepchat', 'Source - Fork', '/repo', {
      isDraft: false,
      disabledAgentTools: ['cronjob', 'custom-tool'],
      orchestrationPolicy: 'proactive'
    })
  })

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

  it('delegates tree deletion and publishes the transaction result in order', async () => {
    const harness = createHarness()
    harness.deletion.deleteSessionTree.mockResolvedValueOnce(['child', 'parent'])

    await harness.coordinator.deleteSession('parent')

    expect(harness.deletion.deleteSessionTree).toHaveBeenCalledExactlyOnceWith('parent')
    expect(harness.projection.notify).toHaveBeenCalledExactlyOnceWith({
      sessionIds: ['child', 'parent'],
      reason: 'deleted'
    })
  })
})
