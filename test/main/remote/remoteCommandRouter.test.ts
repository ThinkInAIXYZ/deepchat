import { permissionReplyCode } from '@/remote/conversation/interaction'
import { describe, expect, it, vi } from 'vitest'
import { RemoteCommandRouter } from '@/remote/conversation/commandRouter'

const createMessage = (
  overrides: Partial<Parameters<RemoteCommandRouter['handleMessage']>[0]> = {}
) => ({
  kind: 'message' as const,
  updateId: 1,
  chatId: 100,
  messageThreadId: 0,
  messageId: 20,
  chatType: 'private',
  fromId: 123,
  text: 'hello',
  command: null,
  ...overrides
})

const createCallbackQuery = (
  overrides: Partial<Parameters<RemoteCommandRouter['handleMessage']>[0]> = {}
) => ({
  kind: 'callback_query' as const,
  updateId: 2,
  chatId: 100,
  messageThreadId: 0,
  messageId: 30,
  chatType: 'private',
  fromId: 123,
  callbackQueryId: 'callback-1',
  data: 'model:token:p:0',
  ...overrides
})

const createBindingStore = () => ({
  getEndpointKey: vi.fn().mockReturnValue('telegram:100:0'),
  getTelegramConfig: vi.fn().mockReturnValue({
    allowlist: [123],
    bindings: {
      'telegram:100:0': { sessionId: 'session-1', updatedAt: 1 }
    },
    streamMode: 'draft',
    defaultWorkdir: ''
  }),
  createModelMenuState: vi.fn().mockReturnValue('menu-token'),
  getModelMenuState: vi.fn(),
  clearModelMenuState: vi.fn(),
  createAgentMenuState: vi.fn().mockReturnValue('agent-token'),
  getAgentMenuState: vi.fn(),
  clearAgentMenuState: vi.fn(),
  createPendingInteractionState: vi.fn().mockReturnValue('pending-token'),
  getPendingInteractionState: vi.fn(),
  clearPendingInteractionState: vi.fn()
})

const createRunner = (overrides: Record<string, unknown> = {}) => ({
  getPendingInteraction: vi.fn().mockResolvedValue(null),
  getDefaultAgentId: vi.fn().mockResolvedValue('deepchat'),
  getDefaultWorkdir: vi.fn().mockResolvedValue(null),
  isSessionModelLocked: vi.fn().mockResolvedValue(false),
  ...overrides
})

const createDeferred = <T>() => {
  let resolve!: (value: T | PromiseLike<T>) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((nextResolve, nextReject) => {
    resolve = nextResolve
    reject = nextReject
  })
  return {
    promise,
    resolve,
    reject
  }
}

describe('RemoteCommandRouter', () => {
  it('returns pairing guidance for unauthorized plain text', async () => {
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({
          ok: false,
          message: 'pair first'
        }),
        pair: vi.fn()
      } as any,
      runner: {} as any,
      bindingStore: {
        getEndpointKey: vi.fn().mockReturnValue('telegram:100:0'),
        getTelegramConfig: vi.fn().mockReturnValue({
          allowlist: [],
          bindings: {},
          streamMode: 'draft'
        })
      } as any,
      getPollerStatus: vi.fn().mockReturnValue({
        state: 'running',
        lastError: null,
        botUser: null
      })
    })

    const result = await router.handleMessage(createMessage())

    expect(result).toEqual({
      replies: ['pair first']
    })
  })

  it('shows /model and /open in help output', async () => {
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn(),
        pair: vi.fn()
      } as any,
      runner: {} as any,
      bindingStore: createBindingStore() as any,
      getPollerStatus: vi.fn()
    })

    const result = await router.handleMessage(
      createMessage({
        text: '/help',
        command: {
          name: 'help',
          args: ''
        }
      })
    )

    expect(result.replies[0]).toContain('/model')
    expect(result.replies[0]).toContain('/open')
  })

  it('creates a provider menu for /model', async () => {
    const runner = createRunner({
      getCurrentSession: vi.fn().mockResolvedValue({
        id: 'session-1',
        title: 'Remote chat',
        providerId: 'openai',
        modelId: 'gpt-5'
      }),
      listAvailableModelProviders: vi.fn().mockResolvedValue([
        {
          providerId: 'openai',
          providerName: 'OpenAI',
          models: [{ modelId: 'gpt-5', modelName: 'GPT-5' }]
        },
        {
          providerId: 'anthropic',
          providerName: 'Anthropic',
          models: [{ modelId: 'claude-3-5-sonnet', modelName: 'Claude 3.5 Sonnet' }]
        }
      ])
    })
    const bindingStore = createBindingStore()
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({
          ok: true,
          userId: 123
        }),
        pair: vi.fn()
      } as any,
      runner: runner as any,
      bindingStore: bindingStore as any,
      getPollerStatus: vi.fn()
    })

    const result = await router.handleMessage(
      createMessage({
        text: '/model',
        command: {
          name: 'model',
          args: ''
        }
      })
    )

    expect(bindingStore.createModelMenuState).toHaveBeenCalledWith(
      'telegram:100:0',
      'session-1',
      expect.any(Array)
    )
    expect(result.outboundActions).toEqual([
      expect.objectContaining({
        type: 'sendMessage',
        text: expect.stringContaining('Choose a provider:'),
        replyMarkup: {
          inline_keyboard: expect.arrayContaining([
            [
              expect.objectContaining({
                text: 'OpenAI'
              })
            ]
          ])
        }
      })
    ])
  })

  it('switches to the selected model from callback query', async () => {
    const bindingStore = createBindingStore()
    bindingStore.getModelMenuState.mockReturnValue({
      endpointKey: 'telegram:100:0',
      sessionId: 'session-1',
      createdAt: Date.now(),
      providers: [
        {
          providerId: 'anthropic',
          providerName: 'Anthropic',
          models: [{ modelId: 'claude-3-5-sonnet', modelName: 'Claude 3.5 Sonnet' }]
        }
      ]
    })

    const runner = createRunner({
      getCurrentSession: vi.fn().mockResolvedValue({
        id: 'session-1',
        title: 'Remote chat',
        providerId: 'openai',
        modelId: 'gpt-5'
      }),
      setSessionModel: vi.fn().mockResolvedValue({
        id: 'session-1',
        title: 'Remote chat',
        providerId: 'anthropic',
        modelId: 'claude-3-5-sonnet'
      })
    })
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({
          ok: true,
          userId: 123
        }),
        pair: vi.fn()
      } as any,
      runner: runner as any,
      bindingStore: bindingStore as any,
      getPollerStatus: vi.fn()
    })

    const result = await router.handleMessage(
      createCallbackQuery({
        data: 'model:menu-token:m:0:0'
      })
    )

    expect(runner.setSessionModel).toHaveBeenCalledWith(
      'telegram:100:0',
      'anthropic',
      'claude-3-5-sonnet'
    )
    expect(bindingStore.clearModelMenuState).toHaveBeenCalledWith('menu-token')
    expect(result.callbackAnswer).toEqual({
      text: 'Model switched.'
    })
    expect(result.outboundActions).toEqual([
      expect.objectContaining({
        type: 'editMessageText',
        messageId: 30,
        text: expect.stringContaining('Model updated.')
      })
    ])
  })

  it('routes plain text to a pending permission response before opening a new turn', async () => {
    const runner = {
      getPendingInteraction: vi.fn().mockResolvedValue({
        type: 'permission',
        messageId: 'assistant-1',
        toolCallId: 'tool-1',
        toolName: 'shell_command',
        toolArgs: '{"command":"git push"}',
        permission: {
          permissionType: 'command',
          description: 'Run git push',
          command: 'git push'
        }
      }),
      respondToPendingInteraction: vi.fn().mockResolvedValue({
        waitingForUserMessage: false,
        execution: {
          sessionId: 'session-1',
          eventId: 'assistant-1',
          getSnapshot: vi.fn()
        }
      })
    }
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({
          ok: true,
          userId: 123
        }),
        pair: vi.fn()
      } as any,
      runner: runner as any,
      bindingStore: createBindingStore() as any,
      getPollerStatus: vi.fn()
    })

    const pending = await runner.getPendingInteraction()
    const oldCode = permissionReplyCode({ ...pending, toolCallId: 'previous' })
    for (const text of ['ALLOW', `ALLOW ${oldCode}`]) {
      await router.handleMessage(createMessage({ text }))
      expect(runner.respondToPendingInteraction).not.toHaveBeenCalled()
    }

    const result = await router.handleMessage(
      createMessage({ text: `ALLOW ${permissionReplyCode(pending)}` })
    )

    expect(runner.respondToPendingInteraction).toHaveBeenCalledWith(
      'telegram:100:0',
      {
        kind: 'permission',
        granted: true
      },
      pending
    )
    expect(result.replies).toEqual(['Approved. Continuing...'])
    expect(result.conversation).toEqual(
      expect.objectContaining({
        sessionId: 'session-1'
      })
    )
  })

  it('re-sends the current pending interaction with buttons', async () => {
    const bindingStore = createBindingStore()
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({
          ok: true,
          userId: 123
        }),
        pair: vi.fn()
      } as any,
      runner: {
        getPendingInteraction: vi.fn().mockResolvedValue({
          type: 'question',
          messageId: 'assistant-2',
          toolCallId: 'tool-2',
          toolName: 'deepchat_question',
          toolArgs: '{}',
          question: {
            question: 'Pick one',
            options: [{ label: 'A' }, { label: 'B' }],
            custom: true,
            multiple: false
          }
        })
      } as any,
      bindingStore: bindingStore as any,
      getPollerStatus: vi.fn()
    })

    const result = await router.handleMessage(
      createMessage({
        text: '/pending',
        command: {
          name: 'pending',
          args: ''
        }
      })
    )

    expect(bindingStore.createPendingInteractionState).toHaveBeenCalledWith('telegram:100:0', {
      type: 'question',
      messageId: 'assistant-2',
      toolCallId: 'tool-2',
      toolName: 'deepchat_question',
      toolArgs: '{}',
      question: {
        question: 'Pick one',
        options: [{ label: 'A' }, { label: 'B' }],
        custom: true,
        multiple: false
      }
    })
    expect(result.outboundActions).toEqual([
      expect.objectContaining({
        type: 'sendMessage',
        text: expect.stringContaining('Question'),
        replyMarkup: {
          inline_keyboard: expect.arrayContaining([
            [
              expect.objectContaining({
                text: 'A'
              }),
              expect.objectContaining({
                text: 'B'
              })
            ]
          ])
        }
      })
    ])
  })

  it('takes a reply as an option number only when it is all digits', async () => {
    const interaction = {
      type: 'question',
      messageId: 'assistant-2',
      toolCallId: 'tool-2',
      toolName: 'ask_user',
      toolArgs: '{}',
      question: {
        question: 'When should I send the report?',
        options: [{ label: 'Right now' }, { label: 'Tomorrow morning' }],
        custom: true,
        multiple: false
      }
    }
    const respondToPendingInteraction = vi
      .fn()
      .mockResolvedValue({ waitingForUserMessage: false, execution: null })
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({ ok: true, userId: 123 }),
        pair: vi.fn()
      } as any,
      runner: createRunner({
        getPendingInteraction: vi.fn().mockResolvedValue(interaction),
        respondToPendingInteraction
      }) as any,
      bindingStore: createBindingStore() as any,
      getPollerStatus: vi.fn()
    })

    const picked = await router.handleMessage(createMessage({ text: '1' }))
    const typed = await router.handleMessage(createMessage({ text: '1 week after the release' }))

    expect(picked.replies).toEqual(['Selected: Right now'])
    expect(typed.replies).toEqual(['Answer received: 1 week after the release'])
    expect(respondToPendingInteraction).toHaveBeenNthCalledWith(
      1,
      'telegram:100:0',
      { kind: 'question_option', optionLabel: 'Right now' },
      interaction
    )
    expect(respondToPendingInteraction).toHaveBeenNthCalledWith(
      2,
      'telegram:100:0',
      { kind: 'question_custom', answerText: '1 week after the release' },
      interaction
    )
  })

  it('refreshes expired pending interaction callbacks with the latest prompt', async () => {
    const bindingStore = createBindingStore()
    bindingStore.getPendingInteractionState.mockReturnValue(null)
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({
          ok: true,
          userId: 123
        }),
        pair: vi.fn()
      } as any,
      runner: {
        getPendingInteraction: vi.fn().mockResolvedValue({
          type: 'permission',
          messageId: 'assistant-3',
          toolCallId: 'tool-3',
          toolName: 'shell_command',
          toolArgs: '{"command":"git push"}',
          permission: {
            permissionType: 'command',
            description: 'Run git push',
            command: 'git push'
          }
        })
      } as any,
      bindingStore: bindingStore as any,
      getPollerStatus: vi.fn()
    })

    const result = await router.handleMessage(
      createCallbackQuery({
        data: 'pending:expired-token:allow'
      })
    )

    expect(bindingStore.createPendingInteractionState).toHaveBeenCalledWith('telegram:100:0', {
      type: 'permission',
      messageId: 'assistant-3',
      toolCallId: 'tool-3',
      toolName: 'shell_command',
      toolArgs: '{"command":"git push"}',
      permission: {
        permissionType: 'command',
        description: 'Run git push',
        command: 'git push'
      }
    })
    expect(result.callbackAnswer).toEqual({
      text: 'Prompt refreshed.'
    })
    expect(result.outboundActions).toEqual([
      expect.objectContaining({
        type: 'editMessageText',
        messageId: 30,
        text: expect.stringContaining('Permission Required'),
        replyMarkup: expect.objectContaining({
          inline_keyboard: expect.any(Array)
        })
      })
    ])
  })

  it.each(['accepted', 'stale'])('acknowledges %s callbacks', async (outcome) => {
    const bindingStore = createBindingStore()
    const deferred = createDeferred<{
      waitingForUserMessage: boolean
      execution: null
    }>()
    const runner = {
      getPendingInteraction: vi.fn().mockResolvedValue({
        type: 'permission',
        messageId: 'assistant-4',
        toolCallId: 'tool-4',
        toolName: 'shell_command',
        toolArgs: '{"command":"git push"}',
        permission: {
          permissionType: 'command',
          description: 'Run git push',
          command: 'git push'
        }
      }),
      respondToPendingInteraction: vi.fn().mockReturnValue(deferred.promise)
    }
    const pending = await runner.getPendingInteraction()
    bindingStore.getPendingInteractionState.mockReturnValue({
      endpointKey: 'telegram:100:0',
      createdAt: Date.now(),
      messageId: 'assistant-4',
      toolCallId: 'tool-4',
      permissionCode: permissionReplyCode(pending)
    })
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({
          ok: true,
          userId: 123
        }),
        pair: vi.fn()
      } as any,
      runner: runner as any,
      bindingStore: bindingStore as any,
      getPollerStatus: vi.fn()
    })

    const result = await Promise.race([
      router.handleMessage(
        createCallbackQuery({
          data: 'pending:pending-token:allow'
        })
      ),
      new Promise<'timeout'>((resolve) => setTimeout(() => resolve('timeout'), 25))
    ])

    expect(runner.respondToPendingInteraction).toHaveBeenCalledWith(
      'telegram:100:0',
      {
        kind: 'permission',
        granted: true
      },
      pending
    )
    if (result === 'timeout') throw new Error('Callback was not acknowledged')
    expect(result.callbackAnswer?.text).toBe('Processing response...')
    expect(result.outboundActions).toBeUndefined()

    if (outcome === 'stale') deferred.reject(new Error('Pending interaction changed'))
    else deferred.resolve({ waitingForUserMessage: false, execution: null })

    const continuation = await result.deferred
    if (outcome === 'stale') expect(continuation?.conversation).toBeUndefined()
    expect(continuation?.outboundActions).toEqual([
      {
        type: 'editMessageText',
        messageId: 30,
        text: expect.stringContaining(
          outcome === 'stale' ? 'Response not applied' : 'Permission handled.'
        ),
        replyMarkup: null
      }
    ])
  })

  it('renders an agent menu for /agent', async () => {
    const runner = createRunner({
      getCurrentSession: vi.fn().mockResolvedValue({
        id: 'session-1',
        title: 'Remote chat',
        agentId: 'deepchat',
        providerId: 'openai',
        modelId: 'gpt-5'
      }),
      listAvailableAgents: vi.fn().mockResolvedValue([
        {
          agentId: 'deepchat',
          agentName: 'DeepChat',
          agentType: 'deepchat',
          source: 'builtin'
        },
        {
          agentId: 'claude-code',
          agentName: 'Claude Code',
          agentType: 'acp',
          source: 'registry'
        }
      ])
    })
    const bindingStore = createBindingStore()
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({ ok: true, userId: 123 }),
        pair: vi.fn()
      } as any,
      runner: runner as any,
      bindingStore: bindingStore as any,
      getPollerStatus: vi.fn()
    })

    const result = await router.handleMessage(
      createMessage({
        text: '/agent',
        command: { name: 'agent', args: '' }
      })
    )

    expect(bindingStore.createAgentMenuState).toHaveBeenCalledWith(
      'telegram:100:0',
      'session-1',
      expect.any(Array)
    )
    expect(result.outboundActions).toEqual([
      expect.objectContaining({
        type: 'sendMessage',
        text: expect.stringContaining('Choose an agent'),
        replyMarkup: {
          inline_keyboard: expect.arrayContaining([
            [expect.objectContaining({ text: expect.stringContaining('DeepChat') })]
          ])
        }
      })
    ])
  })

  it('switches the channel default agent from a callback query', async () => {
    const bindingStore = createBindingStore()
    bindingStore.getAgentMenuState.mockReturnValue({
      endpointKey: 'telegram:100:0',
      sessionId: 'session-1',
      createdAt: Date.now(),
      agents: [
        {
          agentId: 'claude-code',
          agentName: 'Claude Code',
          agentType: 'acp',
          source: 'registry'
        }
      ]
    })
    const setChannelDefaultAgent = vi.fn().mockResolvedValue({
      session: {
        id: 'session-2',
        title: 'New Chat',
        providerId: 'acp',
        modelId: 'claude-code',
        agentId: 'claude-code'
      },
      agent: {
        agentId: 'claude-code',
        agentName: 'Claude Code',
        agentType: 'acp',
        source: 'registry'
      }
    })
    const runner = createRunner({
      getCurrentSession: vi.fn().mockResolvedValue({
        id: 'session-1',
        title: 'Remote chat',
        agentId: 'deepchat',
        providerId: 'openai',
        modelId: 'gpt-5'
      }),
      setChannelDefaultAgent
    })
    const router = new RemoteCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({ ok: true, userId: 123 }),
        pair: vi.fn()
      } as any,
      runner: runner as any,
      bindingStore: bindingStore as any,
      getPollerStatus: vi.fn()
    })

    const result = await router.handleMessage(
      createCallbackQuery({
        data: 'agent:agent-token:a:0'
      })
    )

    expect(setChannelDefaultAgent).toHaveBeenCalledWith('telegram:100:0', 'claude-code')
    expect(bindingStore.clearAgentMenuState).toHaveBeenCalledWith('agent-token')
    expect(result.callbackAnswer).toEqual({ text: 'Agent switched.' })
    expect(result.outboundActions).toEqual([
      expect.objectContaining({
        type: 'editMessageText',
        messageId: 30,
        text: expect.stringContaining('Started a new session')
      })
    ])
  })
})
