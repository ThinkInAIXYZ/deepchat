import type { ProviderSettingsPort } from '@/provider/settings'
import { describe, expect, it, vi } from 'vitest'
import type * as schema from '@agentclientprotocol/sdk'
import type { AcpAgentConfig, AcpSessionEntity } from '@shared/types/acp'
import { AcpProcessManager, type AcpProcessHandle } from '@/agent/acp/runtime/acpProcessManager'
import { AcpSessionManager } from '@/agent/acp/runtime/acpSessionManager'
import { AcpSessionPersistence } from '@/agent/acp/runtime/acpSessionPersistence'
import { RequestError } from '@agentclientprotocol/sdk'
import { AcpAuthenticationRequiredError } from '@/agent/acp/runtime/acpAuthentication'

vi.mock('electron', () => ({
  app: {
    on: vi.fn()
  }
}))

const agent: AcpAgentConfig = { id: 'agent1', name: 'Agent 1', command: 'agent' }
const hooks = () => ({ onSessionUpdate: vi.fn(), onPermission: vi.fn() })

interface HarnessOptions {
  persisted?: boolean
  resumeRejects?: boolean
  loadRejects?: boolean
  getConnectionError?: Error
  unbindError?: Error
  throwingDetach?: boolean
  exitOnRegistration?: boolean
  handles?: AcpProcessHandle[]
  resumeError?: Error
  loadError?: Error
  newError?: Error
}

function createHarness(options: HarnessOptions = {}) {
  const calls: string[] = []
  const updateDisposers: Array<ReturnType<typeof vi.fn>> = []
  const permissionDisposers: Array<ReturnType<typeof vi.fn>> = []
  const exitDisposers: Array<ReturnType<typeof vi.fn>> = []
  const exitHandlers = new Map<string, () => void>()
  let exitedOnRegistration = false
  let persisted: AcpSessionEntity | null = options.persisted
    ? ({ sessionId: 'persisted-session', workdir: '/tmp' } as AcpSessionEntity)
    : null

  const connection = {
    resumeSession: vi.fn(async () => {
      calls.push('resume')
      if (options.resumeError) throw options.resumeError
      if (options.resumeRejects) throw new Error('resume failed')
      return {} as schema.ResumeSessionResponse
    }),
    loadSession: vi.fn(async () => {
      calls.push('load')
      if (options.loadError) throw options.loadError
      if (options.loadRejects) throw new Error('load failed')
      return {} as schema.LoadSessionResponse
    }),
    newSession: vi.fn(async () => {
      calls.push('new')
      if (options.newError) throw options.newError
      return { sessionId: 'new-session' } as schema.NewSessionResponse
    })
  }
  const defaultHandle = {
    supportsSessionResume: true,
    supportsLoadSession: true,
    connection
  } as unknown as AcpProcessHandle
  const getConnection = vi.fn(async () => {
    if (options.getConnectionError) throw options.getConnectionError
    return options.handles?.shift() ?? defaultHandle
  })
  const unbindProcess = options.unbindError
    ? vi.fn().mockRejectedValue(options.unbindError)
    : vi.fn().mockResolvedValue(undefined)
  const processManager = {
    getConnection,
    bindProcess: vi.fn(),
    unbindProcess,
    registerSessionWorkdir: vi.fn(),
    registerSessionListener: vi.fn((_agentId: string, _sessionId: string) => {
      const dispose =
        options.throwingDetach && updateDisposers.length === 0
          ? vi.fn(() => {
              throw new Error('detach failed')
            })
          : vi.fn()
      updateDisposers.push(dispose)
      return dispose
    }),
    registerPermissionResolver: vi.fn(() => {
      const dispose = vi.fn()
      permissionDisposers.push(dispose)
      return dispose
    }),
    registerProcessExitHandler: vi.fn(
      (_agentId: string, sessionId: string, handler: () => void) => {
        exitHandlers.set(sessionId, handler)
        const dispose = vi.fn(() => {
          if (exitHandlers.get(sessionId) === handler) exitHandlers.delete(sessionId)
        })
        exitDisposers.push(dispose)
        if (options.exitOnRegistration && !exitedOnRegistration) {
          exitedOnRegistration = true
          handler()
        }
        return dispose
      }
    ),
    clearSession: vi.fn((sessionId: string) => exitHandlers.delete(sessionId)),
    createAuthChallenge: vi.fn(() => ({
      id: 'challenge-1',
      agentId: 'agent1',
      agentName: 'Agent 1',
      workdir: '/tmp',
      methods: [{ id: 'login', name: 'Login', type: 'agent' }],
      origin: 'draft_session',
      sessionId: 'conv1'
    }))
  } as unknown as AcpProcessManager
  const sessionPersistence = {
    resolveWorkdir: (workdir?: string | null) => workdir?.trim() || '/tmp',
    getSessionData: vi.fn(async () => persisted),
    saveSessionData: vi.fn(
      async (
        conversationId: string,
        agentId: string,
        sessionId: string | null,
        workdir: string | null
      ) => {
        persisted = {
          id: 1,
          conversationId,
          agentId,
          sessionId,
          workdir,
          status: 'active',
          metadata: null,
          createdAt: Date.now(),
          updatedAt: Date.now()
        }
      }
    ),
    clearSession: vi.fn()
  } as unknown as AcpSessionPersistence
  const providerSettings = {
    getAgentMcpSelections: vi.fn().mockResolvedValue([]),
    getMcpServers: vi.fn().mockResolvedValue({})
  } as unknown as ProviderSettingsPort
  const manager = new AcpSessionManager({
    providerId: 'acp',
    processManager,
    sessionPersistence,
    providerSettings,
    mcpSettings: providerSettings as never
  })

  return {
    calls,
    connection,
    clearProcessSession: processManager.clearSession,
    exitDisposers,
    exitHandlers,
    getConnection,
    manager,
    permissionDisposers,
    registerSessionListener: vi.mocked(processManager.registerSessionListener),
    sessionPersistence,
    unbindProcess,
    updateDisposers
  }
}

describe('AcpSessionManager public error handling', () => {
  it.each(['resumeSession', 'loadSession'] as const)(
    'keeps %s history out of the live reply while restoring session state',
    async (method) => {
      const harness = createHarness({ persisted: true, resumeRejects: method === 'loadSession' })
      vi.spyOn(harness.manager, 'resolveMcpServersForAgent').mockResolvedValue([])
      const callbacks = hooks()
      const send = (update: schema.SessionNotification['update']) => {
        const [, sessionId, listener] = harness.registerSessionListener.mock.calls.at(-1)!
        listener({ sessionId, update })
      }
      const mode = { sessionUpdate: 'current_mode_update', currentModeId: 'code' } as const
      harness.connection[method].mockImplementationOnce(async () => {
        send({ sessionUpdate: 'user_message_chunk', content: { type: 'text', text: 'old question' } })
        send({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'old thought' } })
        send({ sessionUpdate: 'tool_call', toolCallId: 'old-tool', title: 'list' })
        send({ sessionUpdate: 'tool_call_update', toolCallId: 'old-tool', status: 'completed' })
        send({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'old answer' } })
        send(mode)
        return {}
      })

      await harness.manager.getOrCreateSession('conv1', agent, callbacks, '/tmp')
      const reply = {
        sessionUpdate: 'agent_message_chunk',
        content: { type: 'text', text: 'new answer' }
      } as const
      send(reply)

      expect(callbacks.onSessionUpdate.mock.calls.map(([event]) => event.update)).toEqual([
        mode,
        reply
      ])
    }
  )

  it.each([
    {
      name: 'resume',
      persisted: true,
      resumeError: RequestError.authRequired(),
      expectedCalls: ['resume']
    },
    {
      name: 'load',
      persisted: true,
      resumeError: new Error('resume failed'),
      loadError: RequestError.authRequired(),
      expectedCalls: ['resume', 'load']
    },
    {
      name: 'new',
      persisted: false,
      newError: RequestError.authRequired(),
      expectedCalls: ['new']
    }
  ])('stops fallback when $name returns auth_required', async (options) => {
    const harness = createHarness(options)

    await expect(
      harness.manager.getOrCreateSession('conv1', agent, hooks(), '/tmp')
    ).rejects.toMatchObject<AcpAuthenticationRequiredError>({
      code: -32000,
      challenge: expect.objectContaining({ id: 'challenge-1' })
    })
    expect(harness.calls).toEqual(options.expectedCalls)
    expect(harness.unbindProcess).not.toHaveBeenCalled()
  })

})

describe('AcpSessionManager public restore matrix', () => {
  it.each([
    {
      name: 'resume succeeds',
      persisted: true,
      resumeRejects: false,
      loadRejects: false,
      expected: ['resume']
    },
    {
      name: 'resume falls back to load',
      persisted: true,
      resumeRejects: true,
      loadRejects: false,
      expected: ['resume', 'load']
    },
    {
      name: 'resume and load fall back to new',
      persisted: true,
      resumeRejects: true,
      loadRejects: true,
      expected: ['resume', 'load', 'new']
    },
    {
      name: 'missing persisted session creates new',
      persisted: false,
      resumeRejects: false,
      loadRejects: false,
      expected: ['new']
    }
  ])('$name', async ({ persisted, resumeRejects, loadRejects, expected }) => {
    const harness = createHarness({ persisted, resumeRejects, loadRejects })

    const result = await harness.manager.getOrCreateSession('conv1', agent, hooks(), '/tmp')

    expect(harness.calls).toEqual(expected)
    expect(result.sessionId).toBe(expected.includes('new') ? 'new-session' : 'persisted-session')
  })

  it('invalidates a live record on process exit and restores without reusing the dead connection', async () => {
    const firstConnection = {
      newSession: vi.fn().mockResolvedValue({ sessionId: 'remote-1' })
    }
    const secondCalls: string[] = []
    const secondConnection = {
      resumeSession: vi.fn(async () => {
        secondCalls.push('resume')
        throw new Error('dead remote')
      }),
      loadSession: vi.fn(async () => {
        secondCalls.push('load')
        throw new Error('missing remote')
      }),
      newSession: vi.fn(async () => {
        secondCalls.push('new')
        return { sessionId: 'remote-2' }
      })
    }
    const harness = createHarness({
      handles: [
        { connection: firstConnection } as unknown as AcpProcessHandle,
        {
          connection: secondConnection,
          supportsSessionResume: true,
          supportsLoadSession: true
        } as unknown as AcpProcessHandle
      ]
    })
    const onProcessExit = vi.fn()

    const first = await harness.manager.getOrCreateSession(
      'conv1',
      agent,
      { ...hooks(), onProcessExit },
      '/tmp'
    )
    const exit = harness.exitHandlers.get('remote-1')
    expect(exit).toBeTypeOf('function')
    harness.exitHandlers.delete('remote-1')
    exit?.()

    expect(harness.manager.getSession('conv1')).toBeNull()
    expect(onProcessExit).toHaveBeenCalledWith('remote-1')
    expect(harness.updateDisposers[0]).toHaveBeenCalledTimes(1)
    expect(harness.permissionDisposers[0]).toHaveBeenCalledTimes(1)
    expect(harness.exitDisposers[0]).toHaveBeenCalledTimes(1)
    expect(harness.clearProcessSession).toHaveBeenCalledWith('remote-1', undefined)
    expect(harness.sessionPersistence.clearSession).not.toHaveBeenCalled()

    const restored = await harness.manager.getOrCreateSession('conv1', agent, hooks(), '/tmp')

    expect(restored).not.toBe(first)
    expect(restored.connection).toBe(secondConnection)
    expect(restored.sessionId).toBe('remote-2')
    expect(secondCalls).toEqual(['resume', 'load', 'new'])
    expect(harness.getConnection).toHaveBeenCalledTimes(2)
  })

  it('shares initialization exit failure across concurrent callers and then recovers', async () => {
    const firstConnection = {
      newSession: vi.fn().mockResolvedValue({ sessionId: 'new-session' })
    }
    const secondConnection = {
      resumeSession: vi.fn().mockResolvedValue({})
    }
    const harness = createHarness({
      exitOnRegistration: true,
      handles: [
        { connection: firstConnection } as unknown as AcpProcessHandle,
        {
          connection: secondConnection,
          supportsSessionResume: true
        } as unknown as AcpProcessHandle
      ]
    })

    const first = harness.manager.getOrCreateSession('conv1', agent, hooks(), '/tmp')
    const second = harness.manager.getOrCreateSession('conv1', agent, hooks(), '/tmp')
    const results = await Promise.allSettled([first, second])

    expect(results[0]).toMatchObject({
      status: 'rejected',
      reason: expect.objectContaining({
        message: expect.stringContaining(
          'Process exited while session new-session was initializing'
        )
      })
    })
    expect(results[1].status).toBe('rejected')
    if (results[0].status === 'rejected' && results[1].status === 'rejected') {
      expect(results[1].reason).toBe(results[0].reason)
    }

    expect(harness.manager.getSession('conv1')).toBeNull()
    expect(harness.manager.getSessionById('new-session')).toBeNull()
    expect(harness.clearProcessSession).toHaveBeenCalledWith('new-session', undefined)
    expect(harness.updateDisposers[0]).toHaveBeenCalledTimes(1)
    expect(harness.permissionDisposers[0]).toHaveBeenCalledTimes(1)
    expect(harness.exitDisposers[0]).toHaveBeenCalledTimes(1)
    expect(harness.sessionPersistence.clearSession).not.toHaveBeenCalled()

    const restored = await harness.manager.getOrCreateSession('conv1', agent, hooks(), '/tmp')

    expect(restored.connection).toBe(secondConnection)
    expect(restored.sessionId).toBe('new-session')
    expect(secondConnection.resumeSession).toHaveBeenCalledTimes(1)
    expect(harness.getConnection).toHaveBeenCalledTimes(2)
  })

  it('cancels shared initialization callers and fences a late resume response', async () => {
    let resolveResume!: (response: schema.ResumeSessionResponse) => void
    const resume = new Promise<schema.ResumeSessionResponse>((resolve) => {
      resolveResume = resolve
    })
    const harness = createHarness({ persisted: true })
    harness.connection.resumeSession.mockImplementation(async () => await resume)
    const controller = new AbortController()
    const unhandled = vi.fn()
    process.on('unhandledRejection', unhandled)

    try {
      const first = harness.manager.getOrCreateSession(
        'conv1',
        agent,
        hooks(),
        '/tmp',
        controller.signal
      )
      await vi.waitFor(() => expect(harness.connection.resumeSession).toHaveBeenCalledTimes(1))
      const second = harness.manager.getOrCreateSession('conv1', agent, hooks(), '/tmp')

      controller.abort()
      const results = await Promise.allSettled([first, second])

      expect(results[0]).toMatchObject({
        status: 'rejected',
        reason: expect.objectContaining({ name: 'AbortError' })
      })
      expect(results[1].status).toBe('rejected')
      if (results[0].status === 'rejected' && results[1].status === 'rejected') {
        expect(results[1].reason).toBe(results[0].reason)
      }
      await vi.waitFor(() => expect(harness.updateDisposers[0]).toHaveBeenCalledTimes(1))
      expect(harness.permissionDisposers[0]).toHaveBeenCalledTimes(1)
      expect(harness.exitDisposers[0]).toHaveBeenCalledTimes(1)
      expect(harness.manager.listSessions()).toEqual([])
      expect(harness.sessionPersistence.saveSessionData).not.toHaveBeenCalled()

      resolveResume({})
      await new Promise<void>((resolve) => setImmediate(resolve))

      expect(harness.manager.listSessions()).toEqual([])
      expect(harness.sessionPersistence.saveSessionData).not.toHaveBeenCalled()
      expect(unhandled).not.toHaveBeenCalled()
    } finally {
      process.off('unhandledRejection', unhandled)
    }
  })
})
