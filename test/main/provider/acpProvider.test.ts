import { beforeEach, describe, it, expect, vi } from 'vitest'
import { AcpProvider } from '../../../src/main/provider/providers/acpProvider'
import { AcpSessionController } from '@/agent/acp/runtime'
import { AcpPromptController } from '@/agent/acp/client'
import type { AcpConfigState } from '@shared/types/acp'

const publishDeepchatEventMock = vi.hoisted(() => vi.fn())

vi.mock('electron', () => ({
  app: {
    getVersion: vi.fn(() => '0.0.0-test'),
    getPath: vi.fn(() => '/tmp')
  }
}))

vi.mock('@/platform/proxy', () => ({
  proxyConfig: {
    getProxyUrl: vi.fn().mockReturnValue(null)
  }
}))

describe('AcpProvider runDebugAction error handling', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  const agent = { id: 'agent1', name: 'Agent 1' }
  const attachSessionController = (
    provider: any,
    sessionManager: any,
    processManager: any = {},
    persistence: any = {}
  ) => {
    provider.acpRuntime = {
      sessionController: new AcpSessionController(sessionManager, processManager, persistence, {
        modesReady: (input) =>
          publishDeepchatEventMock('sessions.acp.modes.ready', {
            ...input,
            version: Date.now()
          }),
        configOptionsReady: (input) =>
          publishDeepchatEventMock('sessions.acp.configOptions.ready', {
            ...input,
            version: Date.now()
          }),
        commandsReady: (input) =>
          publishDeepchatEventMock('sessions.acp.commands.ready', {
            ...input,
            version: Date.now()
          })
      })
    }
  }
  const createStandaloneProvider = () => {
    let resolveFirstPrompt!: (response: { stopReason: string }) => void
    const prompt = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<{ stopReason: string }>((resolve) => {
            resolveFirstPrompt = resolve
          })
      )
      .mockResolvedValue({ stopReason: 'end_turn' })
    const cancel = vi.fn().mockResolvedValue(undefined)
    const session = {
      sessionId: 'standalone-session',
      conversationId: 'agent1',
      agentId: 'agent1',
      promptCapabilities: {},
      systemPromptSent: false,
      connection: { prompt, cancel }
    }
    const open = vi.fn().mockResolvedValue(session)
    const clearMappedSession = vi.fn()
    const provider = Object.create(AcpProvider.prototype) as any
    provider.provider = { id: 'acp', name: 'ACP' }
    provider.providerSettings = {
      getModelConfig: vi.fn().mockReturnValue({})
    }
    provider.agentSettings = {
      getAcpEnabled: vi.fn().mockResolvedValue(true),
      getAcpAgents: vi.fn().mockResolvedValue([agent])
    }
    provider.sessionPersistence = {
      getWorkdir: vi.fn().mockResolvedValue('/tmp'),
      startTurn: vi.fn().mockResolvedValue(undefined),
      finishTurn: vi.fn().mockResolvedValue(undefined)
    }
    provider.acpRuntime = {
      sessionController: { open, clearMappedSession }
    }
    provider.promptController = new AcpPromptController()
    provider.messageFormatter = {
      format: vi.fn().mockReturnValue({ blocks: [], includedSystemPrompt: false })
    }
    provider.pendingPermissions = new Map()
    provider.emitRequestTrace = vi.fn().mockResolvedValue(undefined)

    return {
      provider,
      prompt,
      cancel,
      open,
      clearMappedSession,
      resolveFirstPrompt: (response: { stopReason: string }) => resolveFirstPrompt(response)
    }
  }
  const createConfigState = (modelValue = 'gpt-5'): AcpConfigState => ({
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
        id: 'safe_edits',
        label: 'Safe Edits',
        type: 'boolean',
        currentValue: true
      }
    ]
  })

  it('keeps the active standalone owner until its cancelled ACP prompt settles', async () => {
    const { provider, prompt, cancel, open, resolveFirstPrompt } = createStandaloneProvider()
    const controller = new AbortController()
    const reason = new DOMException('Memory request aborted', 'AbortError')
    const first = provider.generateText('first', 'agent1', undefined, undefined, {
      signal: controller.signal
    })
    await vi.waitFor(() => expect(prompt).toHaveBeenCalledOnce())

    const second = provider.generateText('second', 'agent1')
    controller.abort(reason)
    const firstAssertion = expect(first).rejects.toBe(reason)
    await vi.waitFor(() => expect(cancel).toHaveBeenCalledOnce())

    expect(open).toHaveBeenCalledTimes(1)
    expect(prompt).toHaveBeenCalledTimes(1)

    resolveFirstPrompt({ stopReason: 'cancelled' })
    await firstAssertion
    await expect(second).resolves.toEqual({ content: '', reasoning_content: '' })

    expect(open).toHaveBeenCalledTimes(2)
    expect(prompt).toHaveBeenCalledTimes(2)
    expect(cancel).toHaveBeenCalledTimes(1)
  })

  it('removes an aborted queued standalone request without opening the shared session', async () => {
    const { provider, prompt, cancel, open, resolveFirstPrompt } = createStandaloneProvider()
    const first = provider.generateText('first', 'agent1')
    await vi.waitFor(() => expect(prompt).toHaveBeenCalledOnce())
    const controller = new AbortController()
    const reason = new DOMException('Queued request aborted', 'AbortError')
    const queued = provider.generateText('queued', 'agent1', undefined, undefined, {
      signal: controller.signal
    })

    controller.abort(reason)

    await expect(queued).rejects.toBe(reason)
    expect(open).toHaveBeenCalledTimes(1)
    expect(prompt).toHaveBeenCalledTimes(1)
    expect(cancel).not.toHaveBeenCalled()

    resolveFirstPrompt({ stopReason: 'end_turn' })
    await expect(first).resolves.toEqual({ content: '', reasoning_content: '' })
  })

  it('binds and closes debug sessions with the owning connection ID', async () => {
    const unstableForkSession = vi.fn().mockResolvedValue({ sessionId: 'forked-session' })
    const closeSession = vi.fn().mockResolvedValue({})
    const clearSession = vi.fn()
    const registerSessionWorkdir = vi.fn()
    const registerSessionListener = vi.fn().mockReturnValue(() => {})
    const registerPermissionResolver = vi.fn().mockReturnValue(() => {})
    const provider = Object.create(AcpProvider.prototype) as any
    provider.publishEvent = publishDeepchatEventMock
    provider.agentSettings = {
      getAcpAgents: vi.fn().mockResolvedValue([agent])
    }
    provider.processManager = {
      getDebugEvents: vi.fn().mockReturnValue([]),
      registerSessionWorkdir,
      registerSessionListener,
      registerPermissionResolver,
      clearSession,
      getConnection: vi.fn().mockResolvedValue({
        workdir: '/tmp/debug-workdir',
        connectionId: 'debug-connection',
        supportsSessionFork: true,
        supportsSessionClose: true,
        connection: {
          closeSession,
          unstable_forkSession: unstableForkSession
        },
        status: 'ready',
        agentId: 'agent1'
      })
    }
    provider.sessionManager = {
      resolveMcpServersForAgent: vi.fn().mockResolvedValue([])
    }

    const result = await provider.runDebugAction({
      requestId: 'debug-request-8',
      agentId: 'agent1',
      action: 'sessionFork',
      sessionId: 'source-session',
      payload: { cwd: '/tmp/debug-workdir', mcpServers: [] }
    } as any)

    expect(result.status).toBe('ok')
    expect(result.sessionId).toBe('forked-session')
    expect(unstableForkSession).toHaveBeenCalledWith({
      cwd: '/tmp/debug-workdir',
      mcpServers: [],
      sessionId: 'source-session'
    })
    expect(registerSessionWorkdir).toHaveBeenCalledWith(
      'forked-session',
      '/tmp/debug-workdir',
      undefined,
      'debug-connection'
    )
    expect(registerSessionListener).toHaveBeenCalledWith(
      'agent1',
      'forked-session',
      expect.any(Function),
      'debug-connection'
    )
    expect(registerPermissionResolver).toHaveBeenCalledWith(
      'agent1',
      'forked-session',
      expect.any(Function),
      'debug-connection'
    )
    const closed = await provider.runDebugAction({
      requestId: 'close',
      agentId: 'agent1',
      action: 'sessionClose',
      sessionId: 'forked-session'
    })
    expect(closed.status).toBe('ok')
    expect(closeSession).toHaveBeenCalledWith({ sessionId: 'forked-session' })
    expect(clearSession).toHaveBeenCalledWith('forked-session', 'debug-connection')
  })

  it('maps execute permissions to command and includes the raw command', () => {
    const provider = Object.create(AcpProvider.prototype) as any
    provider.publishEvent = publishDeepchatEventMock
    provider.provider = { id: 'acp', name: 'ACP' }

    const payload = provider.buildPermissionPayload(
      {
        sessionId: 'session-1',
        toolCall: {
          toolCallId: 'tc-terminal',
          title: 'Terminal',
          kind: 'execute',
          rawInput: { command: 'dir' }
        },
        options: []
      },
      {
        conversationId: 'conv-1',
        agent: {
          id: 'agent1',
          name: 'Claude Agent',
          command: 'claude'
        }
      },
      'req-1'
    )

    expect(payload.permissionType).toBe('command')
    expect(payload.command).toBe('dir')
    expect(payload.description).toBe('components.messageBlockPermissionRequest.description.command')
  })

  it('cancels pending permission requests when they time out', async () => {
    vi.useFakeTimers()

    try {
      const provider = Object.create(AcpProvider.prototype) as any
      provider.publishEvent = publishDeepchatEventMock
      provider.pendingPermissions = new Map()

      const { requestId, promise } = provider.registerPendingPermission(
        {
          sessionId: 'session-1',
          toolCall: {
            toolCallId: 'tc-terminal',
            title: 'Terminal',
            kind: 'execute',
            rawInput: { command: 'dir' }
          },
          options: []
        },
        {
          conversationId: 'conv-1',
          agent: { id: 'agent1', name: 'Claude Agent', command: 'claude' }
        }
      )

      expect(provider.pendingPermissions.has(requestId)).toBe(true)

      await vi.advanceTimersByTimeAsync(60_000)

      await expect(promise).resolves.toEqual({ outcome: { outcome: 'cancelled' } })
      expect(provider.pendingPermissions.has(requestId)).toBe(false)
      expect(vi.getTimerCount()).toBe(0)
    } finally {
      vi.useRealTimers()
    }
  })

  it('cancels pending and late permission requests after caller abort', async () => {
    const provider = Object.create(AcpProvider.prototype) as any
    provider.provider = { id: 'acp', name: 'ACP' }
    provider.pendingPermissions = new Map()
    const queue = { push: vi.fn() }
    const params = {
      sessionId: 'session-1',
      toolCall: {
        toolCallId: 'tc-terminal',
        title: 'Terminal',
        kind: 'execute',
        rawInput: { command: 'dir' }
      },
      options: []
    }
    const context = {
      conversationId: 'conv-1',
      agent: { id: 'agent1', name: 'Claude Agent', command: 'claude' }
    }
    const controller = new AbortController()

    const pending = provider.handlePermissionRequest(queue, params, context, controller.signal)
    await vi.waitFor(() => expect(queue.push).toHaveBeenCalledTimes(2))
    controller.abort(new DOMException('Memory request aborted', 'AbortError'))

    await expect(pending).resolves.toEqual({ outcome: { outcome: 'cancelled' } })
    expect(provider.pendingPermissions.size).toBe(0)

    const lateQueue = { push: vi.fn() }
    await expect(
      provider.handlePermissionRequest(lateQueue, params, context, controller.signal)
    ).resolves.toEqual({ outcome: { outcome: 'cancelled' } })
    expect(lateQueue.push).not.toHaveBeenCalled()
  })

  it('clears pending permission timeout when resolving a request', async () => {
    vi.useFakeTimers()

    try {
      const provider = Object.create(AcpProvider.prototype) as any
      provider.publishEvent = publishDeepchatEventMock
      provider.pendingPermissions = new Map()

      const { requestId, promise } = provider.registerPendingPermission(
        {
          sessionId: 'session-1',
          toolCall: {
            toolCallId: 'tc-terminal',
            title: 'Terminal',
            kind: 'execute',
            rawInput: { command: 'dir' }
          },
          options: [{ optionId: 'allow-1', kind: 'allow_once', name: 'Allow' }]
        },
        {
          conversationId: 'conv-1',
          agent: { id: 'agent1', name: 'Claude Agent', command: 'claude' }
        }
      )

      await provider.resolvePermissionRequest(requestId, true)

      await expect(promise).resolves.toEqual({
        outcome: { outcome: 'selected', optionId: 'allow-1' }
      })
      expect(provider.pendingPermissions.has(requestId)).toBe(false)
      expect(vi.getTimerCount()).toBe(0)
    } finally {
      vi.useRealTimers()
    }
  })

  it('writes session config options using the full response state and syncs the bound process cache', async () => {
    const initialConfig = createConfigState()
    const updatedConfigOptions = [
      {
        id: 'model',
        name: 'Model',
        type: 'select',
        category: 'model',
        currentValue: 'gpt-5-mini',
        options: [
          { value: 'gpt-5', name: 'gpt-5' },
          { value: 'gpt-5-mini', name: 'gpt-5-mini' }
        ]
      },
      {
        id: 'safe_edits',
        name: 'Safe Edits',
        type: 'boolean',
        currentValue: true
      }
    ]
    const session = {
      sessionId: 's-1',
      agentId: 'agent1',
      workdir: '/tmp/workspace',
      configState: initialConfig,
      connection: {
        setSessionConfigOption: vi.fn().mockResolvedValue({
          configOptions: updatedConfigOptions
        })
      }
    }

    const provider = Object.create(AcpProvider.prototype) as any
    provider.publishEvent = publishDeepchatEventMock
    provider.sessionManager = {
      getSession: vi.fn().mockReturnValue(session)
    }
    provider.processManager = {
      updateBoundProcessConfigState: vi.fn().mockReturnValue(true)
    }
    attachSessionController(provider, provider.sessionManager, provider.processManager)

    const nextState = await provider.setSessionConfigOption('conv-1', 'model', 'gpt-5-mini')

    expect(session.connection.setSessionConfigOption).toHaveBeenCalledWith({
      sessionId: 's-1',
      configId: 'model',
      value: 'gpt-5-mini'
    })
    expect(nextState).toEqual({
      source: 'configOptions',
      options: [
        {
          id: 'model',
          label: 'Model',
          description: null,
          type: 'select',
          category: 'model',
          currentValue: 'gpt-5-mini',
          options: [
            {
              value: 'gpt-5',
              label: 'gpt-5',
              description: null,
              groupId: null,
              groupLabel: null
            },
            {
              value: 'gpt-5-mini',
              label: 'gpt-5-mini',
              description: null,
              groupId: null,
              groupLabel: null
            }
          ]
        },
        {
          id: 'safe_edits',
          label: 'Safe Edits',
          description: null,
          type: 'boolean',
          category: null,
          currentValue: true
        }
      ]
    })
    expect(session.configState).toEqual(nextState)
    expect(provider.processManager.updateBoundProcessConfigState).toHaveBeenCalledWith(
      'conv-1',
      nextState
    )
    expect(publishDeepchatEventMock).toHaveBeenCalledWith('sessions.acp.configOptions.ready', {
      conversationId: 'conv-1',
      agentId: 'agent1',
      workdir: '/tmp/workspace',
      configState: nextState,
      version: expect.any(Number)
    })
  })

  it('keeps prompt dispatch fail-open when trace persistence fails', async () => {
    const provider = Object.create(AcpProvider.prototype) as any
    provider.publishEvent = publishDeepchatEventMock
    provider.provider = { id: 'acp' }
    provider.promptController = {
      begin: vi.fn().mockReturnValue({
        id: 'turn-trace',
        sessionId: 'session-trace',
        conversationId: 'conv-trace',
        userMessageId: null,
        startedAt: Date.now()
      }),
      complete: vi.fn(),
      fail: vi.fn().mockReturnValue({
        id: 'turn-trace',
        completedAt: Date.now()
      })
    }
    provider.sessionPersistence = {
      startTurn: vi.fn().mockResolvedValue(undefined),
      finishTurn: vi.fn().mockResolvedValue(undefined)
    }

    const prompt = vi.fn().mockResolvedValue({ stopReason: 'end_turn' })
    const queue = {
      push: vi.fn(),
      done: vi.fn()
    }
    const onPromptSucceeded = vi.fn()
    const persistTrace = vi.fn().mockRejectedValue(new Error('trace failed'))

    await provider['runPrompt'](
      {
        sessionId: 'session-trace',
        conversationId: 'conv-trace',
        connection: {
          prompt
        }
      },
      [{ type: 'text', text: 'System instructions:\nBe precise.' }],
      queue,
      {
        requestTraceContext: {
          enabled: true,
          persist: persistTrace
        }
      },
      { onPromptSucceeded }
    )

    expect(persistTrace).toHaveBeenCalledTimes(1)
    expect(prompt).toHaveBeenCalledTimes(1)
    expect(onPromptSucceeded).toHaveBeenCalledTimes(1)
    expect(queue.push).toHaveBeenCalledWith({ type: 'stop', stop_reason: 'complete' })
    expect(queue.done).toHaveBeenCalledTimes(1)
  })
})

describe('AcpProvider catalog ownership', () => {
  const createCatalogProvider = (catalogWriter: {
    replaceFromSource: ReturnType<typeof vi.fn>
  }) => {
    const provider = Object.create(AcpProvider.prototype) as any
    provider.provider = { id: 'acp', name: 'ACP', enable: true }
    provider.providerSettings = { getModelConfig: vi.fn() }
    provider.agentSettings = {
      getAcpEnabled: vi.fn().mockResolvedValue(true),
      getAcpAgents: vi.fn().mockResolvedValue([
        { id: 'agent1', name: 'Agent 1', command: 'agent-one' },
        { id: 'agent2', name: 'Agent 2', command: 'agent-two' }
      ])
    }
    provider.catalogWriter = catalogWriter
    return provider
  }

  it('publishes agent models through the catalog writer instead of persisting directly', async () => {
    const catalogWriter = { replaceFromSource: vi.fn() }
    const provider = createCatalogProvider(catalogWriter)

    await provider.syncCatalogFromAgents()

    expect(catalogWriter.replaceFromSource).toHaveBeenCalledWith(
      'acp',
      [
        expect.objectContaining({ id: 'agent1', isCustom: true, providerId: 'acp' }),
        expect.objectContaining({ id: 'agent2', isCustom: true, providerId: 'acp' })
      ],
      'acp'
    )
    expect(provider.providerSettings.setProviderModels).toBeUndefined()
  })
})
