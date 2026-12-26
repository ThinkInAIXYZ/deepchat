import { permissionReplyCode } from '@/remote/conversation/interaction'
import { describe, expect, it, vi } from 'vitest'
import { FeishuCommandRouter } from '@/remote/channels/feishu/commandRouter'

const createMessage = (
  overrides: Partial<Parameters<FeishuCommandRouter['handleMessage']>[0]> = {}
) => ({
  kind: 'message' as const,
  eventId: 'evt-1',
  chatId: 'oc_100',
  threadId: null,
  messageId: 'om_100',
  chatType: 'p2p' as const,
  senderOpenId: 'ou_123',
  text: 'hello',
  command: null,
  mentionedBot: false,
  mentions: [],
  attachments: [],
  ...overrides
})

const createBindingStore = () => ({
  getFeishuConfig: vi.fn().mockReturnValue({
    pairedUserOpenIds: ['ou_123'],
    bindings: {},
    defaultWorkdir: ''
  })
})

const createRunner = (overrides: Record<string, unknown> = {}) => ({
  getPendingInteraction: vi.fn().mockResolvedValue(null),
  getDefaultAgentId: vi.fn().mockResolvedValue('deepchat'),
  getDefaultWorkdir: vi.fn().mockResolvedValue(null),
  isSessionModelLocked: vi.fn().mockResolvedValue(false),
  ...overrides
})

describe('FeishuCommandRouter', () => {
  it('routes pending permission replies before opening a new turn', async () => {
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
    const router = new FeishuCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({
          ok: true,
          userOpenId: 'ou_123'
        }),
        pair: vi.fn()
      } as any,
      runner: runner as any,
      bindingStore: createBindingStore() as any,
      getRuntimeStatus: vi.fn()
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
      'feishu:oc_100:root',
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

  it('re-sends the current pending question as a card action', async () => {
    const router = new FeishuCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({
          ok: true,
          userOpenId: 'ou_123'
        }),
        pair: vi.fn()
      } as any,
      runner: {
        getPendingInteraction: vi.fn().mockResolvedValue({
          type: 'question',
          messageId: 'assistant-2',
          toolCallId: 'tool-2',
          toolName: 'ask_user',
          toolArgs: '{}',
          question: {
            question: 'Pick one',
            options: [{ label: 'A' }, { label: 'B' }],
            custom: true,
            multiple: false
          }
        })
      } as any,
      bindingStore: createBindingStore() as any,
      getRuntimeStatus: vi.fn()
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

    expect(result.replies).toEqual([])
    expect(result.outboundActions).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          type: 'sendCard',
          fallbackText: expect.stringContaining('Pick one'),
          card: expect.objectContaining({
            header: expect.objectContaining({
              title: expect.objectContaining({
                content: 'Question'
              })
            })
          })
        })
      ])
    )
  })

  it('lists agents for /agent without args', async () => {
    const runner = createRunner({
      getCurrentSession: vi.fn().mockResolvedValue({
        id: 'session-1',
        title: 'Remote',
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
          agentId: 'codex',
          agentName: 'Codex',
          agentType: 'acp',
          source: 'registry'
        }
      ])
    })
    const router = new FeishuCommandRouter({
      authGuard: {
        ensureAuthorized: vi.fn().mockReturnValue({ ok: true, userOpenId: 'ou_123' }),
        pair: vi.fn()
      } as any,
      runner: runner as any,
      bindingStore: createBindingStore() as any,
      getRuntimeStatus: vi
        .fn()
        .mockReturnValue({ state: 'running', lastError: null, botUser: null })
    })

    const result = await router.handleMessage(
      createMessage({
        text: '/agent',
        command: { name: 'agent', args: '' }
      })
    )

    expect(result.replies[0]).toContain('Current agent: deepchat')
    expect(result.replies[0]).toContain('Codex')
    expect(result.replies[0]).toContain('Usage: /agent <id>')
  })
})
