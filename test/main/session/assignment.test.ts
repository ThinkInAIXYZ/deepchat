import { describe, expect, it, vi } from 'vitest'
import type {
  SessionRecord,
  SessionWithState,
  SubagentTapeLinkInput
} from '@shared/types/agent-interface'
import { SessionAssignment, type SessionAgentAssignmentDependencies } from '@/session/assignment'
import { SessionTurn, type SessionTurnDependencies } from '@/session/turn'
import { AgentLifecycleGate } from '@/agent/lifecycleGate'

const createSession = (overrides: Partial<SessionRecord> = {}): SessionRecord => ({
  id: 's1',
  agentId: 'source',
  title: 'Session',
  projectDir: '/source',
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

const materialize = (session: SessionRecord): SessionWithState => ({
  ...session,
  status: 'idle',
  providerId: 'openai',
  modelId: 'gpt-4'
})

function createHarness(initialSessions: SessionRecord[] = [createSession()]) {
  const records = new Map(initialSessions.map((session) => [session.id, session]))
  const hasMessages = new Map(initialSessions.map((session) => [session.id, true]))
  const pendingInputs = new Map(initialSessions.map((session) => [session.id, [] as unknown[]]))
  const settings = {
    getPermissionMode: vi.fn().mockResolvedValue('full_access'),
    setPermissionMode: vi.fn().mockResolvedValue(undefined),
    getGenerationSettings: vi.fn().mockResolvedValue(null),
    updateGenerationSettings: vi.fn().mockResolvedValue({ temperature: 0.2 }),
    setProjectDir: vi.fn().mockResolvedValue(undefined)
  }
  const deepchat = {
    setSessionAgentContext: vi.fn().mockResolvedValue(undefined),
    setModel: vi.fn().mockResolvedValue(undefined),
    getCompactionSnapshot: vi.fn(),
    compact: vi.fn()
  }
  const acpFacet = {
    prepare: vi.fn().mockResolvedValue(undefined),
    updateWorkdir: vi.fn().mockResolvedValue('/repo'),
    getModes: vi.fn(),
    setMode: vi.fn(),
    getConfigOptions: vi.fn().mockResolvedValue({ options: [] }),
    setConfigOption: vi.fn().mockResolvedValue({ options: [] }),
    getCommands: vi.fn().mockResolvedValue([{ name: 'test', description: 'Test' }]),
    closeRuntime: vi.fn().mockResolvedValue(undefined)
  }
  const deepchatHandle = {
    kind: 'deepchat',
    snapshot: vi.fn().mockResolvedValue({
      status: 'idle',
      providerId: 'openai',
      modelId: 'gpt-4'
    }),
    settings,
    deepchat
  }
  const acpHandle = {
    kind: 'acp',
    snapshot: vi.fn().mockResolvedValue({
      status: 'idle',
      providerId: 'acp',
      modelId: 'claude-acp'
    }),
    settings,
    acp: acpFacet
  }
  const sessions = {
    get: vi.fn((sessionId: string) => records.get(sessionId) ?? null),
    list: vi.fn(
      (filters?: { agentId?: string; parentSessionId?: string; includeSubagents?: boolean }) =>
        [...records.values()].filter((session) => {
          if (filters?.agentId && session.agentId !== filters.agentId) return false
          if (filters?.parentSessionId && session.parentSessionId !== filters.parentSessionId) {
            return false
          }
          return filters?.includeSubagents || session.sessionKind === 'regular'
        })
    ),
    update: vi.fn((sessionId: string, fields: Partial<SessionRecord>) => {
      const session = records.get(sessionId)
      if (session) records.set(sessionId, { ...session, ...fields })
    }),
    updateAgentId: vi.fn((sessionId: string, agentId: string) => {
      const session = records.get(sessionId)
      if (session) records.set(sessionId, { ...session, agentId })
    }),
    getDisabledAgentTools: vi.fn(() => []),
    updateDisabledAgentTools: vi.fn(),
    getOrchestrationPolicy: vi.fn(
      (sessionId: string) => records.get(sessionId)?.orchestrationPolicy ?? 'explicit'
    ),
    updateOrchestrationPolicy: vi.fn(
      (sessionId: string, orchestrationPolicy: 'explicit' | 'proactive') => {
        const session = records.get(sessionId)
        if (session) records.set(sessionId, { ...session, orchestrationPolicy })
      }
    )
  }
  const runtime = {
    getSessionAgentKind: vi.fn((sessionId: string) =>
      records.get(sessionId)?.agentId.includes('acp') ? 'acp' : 'deepchat'
    ),
    resolveSession: vi.fn((sessionId: string) => {
      const session = records.get(sessionId)
      const isAcp = session?.agentId.includes('acp')
      return isAcp
        ? {
            kind: 'acp',
            descriptor: { id: session.agentId, kind: 'acp', source: 'manual' },
            handle: acpHandle
          }
        : {
            kind: 'deepchat',
            descriptor: {
              id: session?.agentId ?? 'source',
              kind: 'deepchat',
              source: 'manual',
              config: {}
            },
            handle: deepchatHandle
          }
    }),
    resolveTransferSource: vi.fn((sessionId: string) => ({
      descriptor: { id: records.get(sessionId)?.agentId ?? 'source', kind: 'deepchat' },
      handle: deepchatHandle,
      facet: {
        hasMessages: vi.fn(async () => hasMessages.get(sessionId) ?? true),
        listPendingInputs: vi.fn(async () => pendingInputs.get(sessionId) ?? [])
      }
    })),
    resolveDeepChatTransferTarget: vi.fn(() => ({
      descriptor: { id: 'target', kind: 'deepchat' },
      facet: { setSessionAgentContext: deepchat.setSessionAgentContext }
    })),
    resolveSubagentFacet: vi.fn(() => ({
      kind: 'deepchat',
      descriptor: { id: 'source', kind: 'deepchat' },
      facet: {
        linkTape: vi.fn((input: SubagentTapeLinkInput) =>
          Promise.resolve({
            linkEntry: { sessionId: input.parentSessionId, entryId: 1 },
            childSessionId: input.childSessionId,
            childHeadEntryId: 2,
            childEntryCount: 2,
            outcome: input.outcome
          })
        )
      }
    }))
  }
  const policy = {
    resolveCreateAssignment: vi.fn(),
    resolveAcpDraftAssignment: vi.fn(),
    resolveSubagentAssignment: vi.fn(),
    resolveTransferTarget: vi.fn(async (_agentId: string, projectDir: string | null) => ({
      agentId: 'target',
      providerId: 'openai',
      modelId: 'gpt-4',
      projectDir: projectDir ?? '/target',
      permissionMode: 'full_access',
      disabledAgentTools: ['write']
    })),
    assertAcpSessionHasWorkdir: vi.fn((providerId: string, projectDir: string | null) => {
      if (providerId === 'acp' && !projectDir) throw new Error('workdir required')
    })
  }
  const projection = {
    materialize: vi.fn(async (sessionId: string) => {
      const session = records.get(sessionId)
      return session ? materialize(session) : null
    }),
    notify: vi.fn()
  }
  const deletion = { deleteSessionTree: vi.fn().mockResolvedValue([]) }
  const environment = { syncPath: vi.fn() }
  const acp = {
    setAcpWorkdir: vi.fn().mockResolvedValue(undefined),
    getAcpSessionConfigOptions: vi.fn().mockResolvedValue({ options: [] }),
    setAcpSessionConfigOption: vi.fn().mockResolvedValue({ options: [] }),
    getAcpSessionCommands: vi.fn().mockResolvedValue([{ name: 'compat', description: 'Compat' }]),
    clearAcpSession: vi.fn().mockResolvedValue(undefined)
  }
  const agentLifecycle = new AgentLifecycleGate()
  const dependencies = {
    sessions,
    runtime,
    policy,
    projection,
    deletion,
    environment,
    acp,
    agentLifecycle
  } as unknown as SessionAgentAssignmentDependencies

  return {
    coordinator: new SessionAssignment(dependencies),
    records,
    hasMessages,
    pendingInputs,
    sessions,
    runtime,
    policy,
    projection,
    deletion,
    environment,
    acp,
    settings,
    deepchat,
    deepchatHandle,
    acpHandle,
    acpFacet,
    agentLifecycle
  }
}

describe('SessionAssignment', () => {
  it('skips a conversation moved to another agent while checking a bulk deletion', async () => {
    const harness = createHarness()
    harness.deepchatHandle.snapshot.mockImplementationOnce(async () => {
      await harness.coordinator.moveSessionToAgent('s1', 'target')
      return { status: 'idle' }
    })

    await expect(harness.coordinator.deleteAgentSessions('source')).resolves.toEqual([])
    expect(harness.sessions.get('s1')?.agentId).toBe('target')
    expect(harness.deletion.deleteSessionTree).not.toHaveBeenCalled()
  })

  it('preserves a draft that received a message while another conversation moved', async () => {
    const harness = createHarness([createSession(), createSession({ id: 'draft', isDraft: true })])
    harness.hasMessages.set('draft', false)
    harness.deepchat.setSessionAgentContext.mockImplementationOnce(async () => {
      await harness.coordinator.runWithSessionOperationGate('draft', async () => {
        harness.sessions.update('draft', { isDraft: false })
        harness.hasMessages.set('draft', true)
      })
    })

    await expect(harness.coordinator.moveAgentSessions('source', 'target')).rejects.toThrow(
      'Partial transfer completed: 1 moved.'
    )
    expect(harness.deletion.deleteSessionTree).not.toHaveBeenCalled()
    expect(harness.sessions.get('draft')?.agentId).toBe('source')
  })

  it('keeps failed transcript and pending checks conservative', async () => {
    const harness = createHarness([
      createSession({ id: 'draft', isDraft: true }),
      createSession({ id: 'pending', isDraft: true })
    ])
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    harness.runtime.resolveTransferSource.mockImplementation((sessionId: string) => ({
      handle: harness.deepchatHandle,
      facet: {
        hasMessages:
          sessionId === 'draft'
            ? vi.fn().mockRejectedValue(new Error('transcript failed'))
            : vi.fn().mockResolvedValue(false),
        listPendingInputs:
          sessionId === 'pending'
            ? vi.fn().mockRejectedValue(new Error('pending failed'))
            : vi.fn().mockResolvedValue([])
      }
    }))

    await expect(harness.coordinator.getAgentTransferImpact('source')).resolves.toMatchObject({
      emptyDrafts: 1,
      movableSessions: 1,
      blockedSessions: 1,
      samples: [
        expect.objectContaining({ id: 'draft', blockReason: undefined }),
        expect.objectContaining({ id: 'pending', blockReason: 'pending-input' })
      ]
    })
    expect(warn).toHaveBeenCalledTimes(2)
    warn.mockRestore()
  })

  it('owns permission, generation, orchestration, and disabled-tool settings', async () => {
    const harness = createHarness()
    harness.sessions.getDisabledAgentTools.mockReturnValue(['read', 'deepchat_mcp_cua_click'])
    harness.settings.getGenerationSettings.mockResolvedValue({ temperature: 0.7 })

    await expect(harness.coordinator.getPermissionMode('s1')).resolves.toBe('full_access')
    await harness.coordinator.setPermissionMode('s1', 'auto_approve')
    await expect(harness.coordinator.getSessionGenerationSettings('s1')).resolves.toEqual({
      temperature: 0.7
    })
    await expect(
      harness.coordinator.updateSessionGenerationSettings('s1', { temperature: 0.2 })
    ).resolves.toEqual({ temperature: 0.2 })
    await expect(harness.coordinator.getSessionDisabledAgentTools('s1')).resolves.toEqual([
      'deepchat_mcp_freefall_click',
      'read'
    ])
    await expect(harness.coordinator.getOrchestrationPolicy('s1')).resolves.toBe('explicit')
    await expect(harness.coordinator.updateOrchestrationPolicy('s1', 'proactive')).resolves.toBe(
      'proactive'
    )
    await expect(
      harness.coordinator.updateSessionDisabledAgentTools('s1', ['find', 'write', 'write'])
    ).resolves.toEqual(['write'])

    expect(harness.settings.setPermissionMode).toHaveBeenCalledWith('auto_approve')
    expect(harness.settings.updateGenerationSettings).toHaveBeenCalledWith({ temperature: 0.2 })
    expect(harness.sessions.updateDisabledAgentTools).toHaveBeenCalledWith('s1', ['write'])
    expect(harness.sessions.updateOrchestrationPolicy).toHaveBeenCalledWith('s1', 'proactive')
  })

  it('routes direct and compatibility ACP commands and config through narrow controls', async () => {
    const harness = createHarness([
      createSession({ id: 'direct', agentId: 'claude-acp' }),
      createSession({ id: 'compat', agentId: 'source' })
    ])
    harness.deepchatHandle.snapshot.mockResolvedValue({
      status: 'idle',
      providerId: 'acp',
      modelId: 'claude-acp'
    })

    await expect(harness.coordinator.getAcpSessionCommands('direct')).resolves.toEqual([
      { name: 'test', description: 'Test' }
    ])
    await expect(harness.coordinator.getAcpSessionCommands('compat')).resolves.toEqual([
      { name: 'compat', description: 'Compat' }
    ])
    await expect(harness.coordinator.getAcpSessionConfigOptions('direct')).resolves.toEqual({
      options: []
    })
    await expect(
      harness.coordinator.setAcpSessionConfigOption('direct', 'mode', 'plan')
    ).resolves.toEqual({ options: [] })
    await expect(harness.coordinator.getAcpSessionConfigOptions('compat')).resolves.toEqual({
      options: []
    })
    await expect(
      harness.coordinator.setAcpSessionConfigOption('compat', 'mode', 'plan')
    ).resolves.toEqual({ options: [] })
    expect(harness.acpFacet.getCommands).toHaveBeenCalledOnce()
    expect(harness.acp.getAcpSessionCommands).toHaveBeenCalledWith('compat')
    expect(harness.acpFacet.getConfigOptions).toHaveBeenCalledOnce()
    expect(harness.acpFacet.setConfigOption).toHaveBeenCalledWith('mode', 'plan')
    expect(harness.acp.getAcpSessionConfigOptions).toHaveBeenCalledWith('compat')
    expect(harness.acp.setAcpSessionConfigOption).toHaveBeenCalledWith('compat', 'mode', 'plan')
  })

  it.each([
    {
      name: 'send',
      invoke: (turn: SessionTurn) => turn.sendMessage('s1', 'After transfer'),
      expectedResult: { requestId: 'request-1', messageId: 'message-1' }
    },
    {
      name: 'retry',
      invoke: (turn: SessionTurn) => turn.retryMessage('s1', 'message-1'),
      expectedResult: { requestId: 'request-1', messageId: 'message-1' }
    }
  ])(
    'holds a concurrent $name until transfer runtime and persisted Agent state agree',
    async ({ name, invoke, expectedResult }) => {
      const harness = createHarness()
      let releaseRuntimeContext!: () => void
      let markRuntimeContextStarted!: () => void
      const runtimeContextGate = new Promise<void>((resolve) => {
        releaseRuntimeContext = resolve
      })
      const runtimeContextStarted = new Promise<void>((resolve) => {
        markRuntimeContextStarted = resolve
      })
      harness.deepchat.setSessionAgentContext.mockImplementation(async () => {
        markRuntimeContextStarted()
        await runtimeContextGate
      })

      const pendingRecord = {
        id: 'pending-1',
        sessionId: 's1',
        mode: 'queue' as const,
        state: 'pending' as const,
        payload: { text: 'Pending', files: [] },
        queueOrder: 1,
        claimedAt: null,
        consumedAt: null,
        createdAt: 100,
        updatedAt: 100
      }
      const observedAgentIds: string[] = []
      const send = vi.fn().mockResolvedValue({ requestId: 'request-1', messageId: 'message-1' })
      const prepareRetryMessage = vi.fn().mockResolvedValue({
        content: { text: 'Retry', files: [] },
        projectDir: '/source',
        sourceOrderSeq: 1,
        retryFromOrderSeq: 2,
        sourceMessageId: 'user-1'
      })
      const resolveSession = vi.fn(() => {
        observedAgentIds.push(harness.records.get('s1')?.agentId ?? 'missing')
        return {
          kind: 'deepchat' as const,
          pending: {
            steerActiveTurn: vi.fn().mockResolvedValue(undefined),
            list: vi.fn().mockResolvedValue([]),
            queue: vi.fn().mockResolvedValue(pendingRecord),
            update: vi.fn().mockResolvedValue(pendingRecord),
            move: vi.fn().mockResolvedValue([pendingRecord]),
            steer: vi.fn().mockResolvedValue({
              ...pendingRecord,
              mode: 'steer' as const,
              state: 'claimed' as const
            }),
            delete: vi.fn().mockResolvedValue(undefined)
          },
          toolInteractions: {
            respond: vi.fn().mockResolvedValue({ resumed: false })
          },
          send,
          cancel: vi.fn().mockResolvedValue(undefined),
          snapshot: vi.fn().mockResolvedValue({
            status: 'idle' as const,
            providerId: 'openai',
            modelId: 'gpt-4',
            permissionMode: 'full_access' as const
          }),
          compaction: {
            getState: vi.fn().mockResolvedValue({
              status: 'idle' as const,
              cursorOrderSeq: 1,
              summaryUpdatedAt: null
            }),
            compact: vi.fn().mockResolvedValue({
              compacted: false,
              state: { status: 'idle' as const, cursorOrderSeq: 1, summaryUpdatedAt: null }
            })
          }
        }
      })
      const turnDependencies: SessionTurnDependencies = {
        sessions: harness.sessions,
        runtime: { resolveSession },
        transcript: {
          hasMessages: vi.fn().mockResolvedValue(true),
          clearMessages: vi.fn().mockResolvedValue(undefined),
          prepareRetryMessage,
          deleteMessage: vi.fn().mockResolvedValue(undefined),
          editUserMessage: vi.fn().mockResolvedValue(null)
        },
        workdir: harness.coordinator,
        projection: {
          notify: vi.fn(),
          scheduleTitleGeneration: vi.fn()
        }
      }
      const turn = new SessionTurn(turnDependencies)

      const transfer = harness.coordinator.moveSessionToAgent('s1', 'target')
      await runtimeContextStarted

      const pendingOperation = invoke(turn)
      expect(resolveSession).not.toHaveBeenCalled()
      expect(prepareRetryMessage).not.toHaveBeenCalled()
      expect(harness.records.get('s1')?.agentId).toBe('source')

      releaseRuntimeContext()
      await transfer
      await expect(pendingOperation).resolves.toEqual(expectedResult)

      expect(observedAgentIds).toEqual(['target'])
      expect(send).toHaveBeenCalledOnce()
      if (name === 'retry') {
        expect(prepareRetryMessage).toHaveBeenCalledWith('s1', 'message-1')
      } else {
        expect(prepareRetryMessage).not.toHaveBeenCalled()
      }
    }
  )
})
