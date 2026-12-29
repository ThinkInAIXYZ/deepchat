import { describe, expect, it, vi } from 'vitest'
import { TelegramApiRequestError } from '@/remote/channels/telegram/telegramClient'
import {
  RemoteCommandRouter,
  type RemoteCommandRouteContinuation
} from '@/remote/conversation/commandRouter'
import { RemoteConversationRunner } from '@/remote/conversation/runner'
import { TelegramPoller } from '@/remote/channels/telegram/telegramPoller'
import { TelegramParser } from '@/remote/channels/telegram/telegramParser'
import { TELEGRAM_STREAM_POLL_INTERVAL_MS } from '@/remote/types'

const createClient = () => {
  let nextMessageId = 100

  return {
    getMe: vi.fn().mockResolvedValue({
      id: 123,
      username: 'deepchat_bot'
    }),
    getUpdates: vi.fn(),
    sendMessage: vi.fn().mockImplementation(async () => nextMessageId++),
    sendMessageDraft: vi.fn().mockResolvedValue(undefined),
    sendChatAction: vi.fn().mockResolvedValue(undefined),
    setMessageReaction: vi.fn().mockResolvedValue(undefined),
    answerCallbackQuery: vi.fn().mockResolvedValue(undefined),
    editMessageText: vi.fn().mockResolvedValue(undefined),
    editMessageReplyMarkup: vi.fn().mockResolvedValue(undefined),
    deleteMessage: vi.fn().mockResolvedValue(undefined)
  }
}

const createBindingStore = () => {
  const deliveryStates = new Map<string, any>()

  return {
    getPollOffset: vi.fn().mockReturnValue(0),
    setPollOffset: vi.fn(),
    getTelegramConfig: vi.fn().mockReturnValue({
      streamMode: 'draft'
    }),
    getRemoteDeliveryState: vi.fn((endpointKey: string) => deliveryStates.get(endpointKey) ?? null),
    rememberRemoteDeliveryState: vi.fn((endpointKey: string, state: any) => {
      deliveryStates.set(endpointKey, {
        ...state,
        segments: state.segments.map((segment: any) => ({
          ...segment,
          messageIds: [...segment.messageIds]
        }))
      })
    }),
    clearRemoteDeliveryState: vi.fn((endpointKey: string) => {
      deliveryStates.delete(endpointKey)
    }),
    createPendingInteractionState: vi.fn().mockReturnValue('pending-token'),
    getEndpointKey: vi.fn().mockReturnValue('telegram:100:0'),
    _getDeliveryState: (endpointKey: string) => deliveryStates.get(endpointKey) ?? null
  }
}

const createBlockingUpdates =
  () =>
  ({ signal }: { signal?: AbortSignal }) =>
    new Promise((_, reject) => {
      signal?.addEventListener(
        'abort',
        () => {
          reject(new Error('aborted'))
        },
        { once: true }
      )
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

describe('TelegramPoller', () => {
  it('keeps retrying transient failures without auto-disable callback', async () => {
    vi.useFakeTimers()

    const onFatalError = vi.fn()
    const client = createClient()
    client.getUpdates
      .mockRejectedValueOnce(new Error('network timeout'))
      .mockImplementation(createBlockingUpdates())

    const poller = new TelegramPoller({
      client: client as any,
      parser: {
        parseUpdate: vi.fn()
      } as any,
      router: {} as any,
      bindingStore: {
        getPollOffset: vi.fn().mockReturnValue(0),
        setPollOffset: vi.fn(),
        getTelegramConfig: vi.fn().mockReturnValue({
          streamMode: 'draft'
        })
      } as any,
      onFatalError
    })

    await poller.start()

    await vi.waitFor(() => {
      expect(poller.getStatusSnapshot().state).toBe('backoff')
    })

    await vi.advanceTimersByTimeAsync(1_000)

    await vi.waitFor(() => {
      expect(client.getUpdates).toHaveBeenCalledTimes(2)
      expect(poller.getStatusSnapshot().state).toBe('running')
    })

    expect(onFatalError).not.toHaveBeenCalled()

    await poller.stop()
    vi.useRealTimers()
  })

  describe('/stop and other chats', () => {
    const update = (updateId: number, chatId: number, text: string, extra = {}) => ({
      update_id: updateId,
      message: {
        message_id: updateId,
        date: 0,
        text,
        chat: { id: chatId, type: 'private' },
        from: { id: chatId },
        ...extra
      }
    })

    // Behaves like the runner: only a generation that has already started can be stopped.
    // An ACP agent keeps the call pending until its answer is done or stopped.
    const setup = (agent = 'DeepChat') => {
      const client = { ...createClient(), downloadFileBase64: vi.fn() }
      const generating = new Set<number>()
      const handled: string[] = []
      const router = {
        isTurnRunning: vi.fn(async (endpointKey: string) =>
          generating.has(Number(endpointKey.split(':')[1]))
        ),
        handleMessage: vi.fn(async (event: any) => {
          handled.push(event.text)
          if (event.command?.name === 'stop') {
            return {
              replies: [generating.delete(event.chatId) ? 'Stopped.' : 'Nothing to stop.']
            }
          }
          await new Promise((resolve) => setTimeout(resolve, 50))
          generating.add(event.chatId)
          while (agent === 'ACP' && generating.has(event.chatId)) {
            await new Promise((resolve) => setTimeout(resolve, 10))
          }
          return {
            replies: [],
            conversation: {
              sessionId: `session-${event.chatId}`,
              eventId: event.text,
              getSnapshot: async () => ({
                messageId: event.text,
                text: '',
                deliverySegments: [],
                finalText: `Answer to ${event.text}`,
                completed: !generating.has(event.chatId),
                pendingInteraction: null
              })
            }
          }
        })
      }
      const poller = new TelegramPoller({
        client: client as any,
        parser: new TelegramParser(),
        router: router as any,
        bindingStore: {
          ...createBindingStore(),
          getEndpointKey: vi.fn(({ chatId }: { chatId: number }) => `telegram:${chatId}:0`)
        } as any
      })
      const sent = () =>
        client.sendMessage.mock.calls.map(([target, text]) => [target.chatId, text])
      return { client, generating, handled, router, poller, sent }
    }

    it.each(['DeepChat', 'ACP'])('stops an answer and reads other chats (%s)', async (agent) => {
      vi.useFakeTimers()
      const { client, generating, handled, poller, sent } = setup(agent)
      const later = createDeferred<unknown[]>()
      client.getUpdates
        .mockResolvedValueOnce([update(1, 100, 'write a long report')])
        .mockResolvedValueOnce([update(2, 100, 'and a summary'), update(3, 200, '/stop')])
        .mockReturnValueOnce(later.promise)
        .mockImplementation(createBlockingUpdates())

      try {
        await poller.start()
        await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS * 3)
        // The other chat has its reply and the second message still waits for its turn.
        expect(generating.has(100)).toBe(true)
        expect(handled).toEqual(['write a long report', '/stop'])
        expect(sent()).toEqual([[200, 'Nothing to stop.']])

        later.resolve([update(4, 100, '/stop')])
        await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS * 3)
        expect(sent()).toContainEqual([100, 'Stopped.'])
        expect(handled).toEqual(['write a long report', '/stop', '/stop', 'and a summary'])
        expect(generating.has(100)).toBe(true)
      } finally {
        await poller.stop()
        vi.useRealTimers()
      }
    })

    it.each(['DeepChat', 'ACP'])(
      'stops a message that arrives with its /stop (%s)',
      async (agent) => {
        vi.useFakeTimers()
        const { client, generating, handled, poller, sent } = setup(agent)
        client.getUpdates
          .mockResolvedValueOnce([
            update(1, 100, 'hello'),
            update(2, 100, '/stop'),
            update(3, 100, 'one more')
          ])
          .mockImplementation(createBlockingUpdates())

        try {
          await poller.start()
          await vi.advanceTimersByTimeAsync(agent === 'ACP' ? 125 : 75)
          expect(handled.slice(0, 2)).toEqual(['hello', '/stop'])
          expect(sent()).toContainEqual([100, 'Stopped.'])
          expect(generating.size).toBe(0)

          // Only the message before /stop is stopped.
          await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS * 3)
          expect(handled).toEqual(['hello', '/stop', 'one more'])
          expect(generating.has(100)).toBe(true)
        } finally {
          await poller.stop()
          vi.useRealTimers()
        }
      }
    )

    it('cancels an ACP turn through the real router and runner', async () => {
      vi.useFakeTimers()
      const { client, sent } = setup()
      const session = { id: 'session-1', agentId: 'acp-agent', status: 'idle' }
      const turn = createDeferred<{ requestId: null; messageId: null }>()
      const cancelGeneration = vi.fn(async () => {
        session.status = 'idle'
        turn.resolve({ requestId: null, messageId: null })
      })
      const bindingStore = {
        ...createBindingStore(),
        getEndpointKey: vi.fn(() => 'telegram:100:0'),
        getBinding: vi.fn(() => ({ sessionId: 'session-1', updatedAt: 1 })),
        getActiveEvent: vi.fn(() => null),
        clearActiveEvent: vi.fn()
      }
      const runner = new RemoteConversationRunner(
        {
          turn: {
            // Setting up the agent takes a while, and the call ends with the answer.
            sendMessage: vi.fn(async () => {
              await new Promise((resolve) => setTimeout(resolve, 250))
              session.status = 'generating'
              return await turn.promise
            }),
            cancelGeneration
          },
          projection: { getSession: async () => session, getMessages: async () => [] },
          catalog: { getAgentType: async () => 'acp' },
          resolveDefaultAgentId: async () => 'acp-agent'
        } as any,
        bindingStore as any
      )
      const poller = new TelegramPoller({
        client: client as any,
        parser: new TelegramParser(),
        router: new RemoteCommandRouter({
          runner,
          bindingStore,
          authGuard: { ensureAuthorized: () => ({ ok: true }) }
        } as any),
        bindingStore: bindingStore as any
      })
      client.getUpdates
        .mockResolvedValueOnce([update(1, 100, 'hello'), update(2, 100, '/stop')])
        .mockImplementation(createBlockingUpdates())

      try {
        await poller.start()
        await vi.advanceTimersByTimeAsync(240)
        expect(cancelGeneration).not.toHaveBeenCalled()
        expect(sent()).toEqual([])

        await vi.advanceTimersByTimeAsync(160)
        expect(cancelGeneration).toHaveBeenCalledOnce()
        expect(sent()).toEqual([[100, 'Stopped the active generation.']])
      } finally {
        await poller.stop()
        vi.useRealTimers()
      }
    })

    it('leaves the new turn alone when /stop is still looking up its session', async () => {
      const { client, sent } = setup()
      let binding = { sessionId: 'old', updatedAt: 1 }
      let activeEvent: string | null = 'old-answer'
      const lookup = createDeferred<void>()
      const getSession = vi.fn(async (id: string) => {
        await lookup.promise
        return { id, status: 'generating' }
      })
      const cancelGeneration = vi.fn()
      const bindingStore = {
        ...createBindingStore(),
        getEndpointKey: vi.fn(() => 'telegram:100:0'),
        getBinding: vi.fn(() => binding),
        getActiveEvent: vi.fn(() => activeEvent),
        clearActiveEvent: vi.fn(() => (activeEvent = null))
      }
      const runner = new RemoteConversationRunner(
        {
          turn: { cancelGeneration },
          projection: { getSession, getMessages: async () => [] }
        } as any,
        bindingStore as any
      )
      const router = new RemoteCommandRouter({
        runner,
        bindingStore,
        authGuard: { ensureAuthorized: () => ({ ok: true }) }
      } as any)
      const handleMessage = vi.spyOn(router, 'handleMessage')
      const poller = new TelegramPoller({
        client: client as any,
        parser: new TelegramParser(),
        router,
        bindingStore: bindingStore as any
      })
      client.getUpdates
        .mockResolvedValueOnce([update(1, 100, '/stop')])
        .mockImplementation(createBlockingUpdates())

      await poller.start()
      await vi.waitFor(() => expect(getSession).toHaveBeenCalled())
      await poller.stop()

      // The chat reconnects and starts an answer in another session.
      binding = { sessionId: 'new', updatedAt: 2 }
      activeEvent = 'new-answer'
      lookup.resolve()
      await handleMessage.mock.results[0].value

      expect(getSession).toHaveBeenLastCalledWith('new')
      expect(cancelGeneration).not.toHaveBeenCalled()
      expect(activeEvent).toBe('new-answer')
      expect(sent()).toEqual([])
    })

    it('waits for an attachment before it stops the message, but not in other chats', async () => {
      vi.useFakeTimers()
      const { client, generating, handled, poller } = setup()
      const download = createDeferred<{ data: string; size: number }>()
      client.downloadFileBase64.mockReturnValue(download.promise)
      client.getUpdates
        .mockResolvedValueOnce([
          update(1, 100, '', { document: { file_id: 'file-1' } }),
          update(2, 100, '/stop'),
          update(3, 200, '/stop')
        ])
        .mockImplementation(createBlockingUpdates())

      try {
        await poller.start()
        await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
        expect(handled).toEqual(['/stop'])

        download.resolve({ data: 'ZGF0YQ==', size: 4 })
        await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
        expect(handled).toEqual(['/stop', '', '/stop'])
        expect(generating.size).toBe(0)
      } finally {
        await poller.stop()
        vi.useRealTimers()
      }
    })

    it('does not route a message whose attachment arrives after shutdown', async () => {
      const { client, router, poller } = setup()
      const download = createDeferred<{ data: string; size: number }>()
      client.downloadFileBase64.mockReturnValue(download.promise)
      client.getUpdates
        .mockResolvedValueOnce([update(1, 100, '', { document: { file_id: 'file-1' } })])
        .mockImplementation(createBlockingUpdates())

      await poller.start()
      await vi.waitFor(() => expect(client.downloadFileBase64).toHaveBeenCalled())
      await poller.stop()
      download.resolve({ data: 'ZGF0YQ==', size: 4 })
      await new Promise((resolve) => setTimeout(resolve, 0))

      expect(router.handleMessage).not.toHaveBeenCalled()
    })

    it('sends nothing when an answer arrives after shutdown', async () => {
      const { client, poller, router } = setup()
      const snapshot = createDeferred<any>()
      const getSnapshot = vi.fn(() => snapshot.promise)
      router.handleMessage.mockResolvedValue({
        replies: [],
        conversation: { sessionId: 'session-1', eventId: 'message-1', getSnapshot }
      } as any)
      client.getUpdates
        .mockResolvedValueOnce([update(1, 100, 'hello')])
        .mockImplementation(createBlockingUpdates())

      await poller.start()
      await vi.waitFor(() => expect(getSnapshot).toHaveBeenCalled())
      await poller.stop()
      snapshot.resolve({
        messageId: 'message-1',
        text: 'late',
        deliverySegments: [],
        finalText: 'late',
        completed: true,
        pendingInteraction: null
      })
      await new Promise((resolve) => setTimeout(resolve, 0))

      expect(client.sendMessage).not.toHaveBeenCalled()
    })
  })

  it('streams answer text beside a persistent trace log', async () => {
    vi.useFakeTimers()

    try {
      const client = createClient()
      const bindingStore = createBindingStore()
      client.getUpdates
        .mockResolvedValueOnce([
          {
            update_id: 1,
            message: {
              message_id: 20,
              chat: {
                id: 100,
                type: 'private'
              },
              from: {
                id: 123
              },
              text: 'hello'
            }
          }
        ])
        .mockImplementation(createBlockingUpdates())

      const poller = new TelegramPoller({
        client: client as any,
        parser: {
          parseUpdate: vi.fn().mockReturnValue({
            kind: 'message',
            updateId: 1,
            chatId: 100,
            messageThreadId: 0,
            messageId: 20,
            chatType: 'private',
            fromId: 123,
            text: 'hello',
            command: null
          })
        } as any,
        router: {
          handleMessage: vi.fn().mockResolvedValue({
            replies: [],
            conversation: {
              sessionId: 'session-1',
              eventId: 'msg-1',
              getSnapshot: vi
                .fn()
                .mockResolvedValueOnce({
                  messageId: 'msg-1',
                  text: '',
                  traceText: '💻 shell_command: "git status"',
                  deliverySegments: [
                    {
                      key: 'msg-1:0:process',
                      kind: 'process',
                      text: '💻 shell_command: "git status"',
                      sourceMessageId: 'msg-1'
                    }
                  ],
                  statusText: 'Running: thinking...',
                  finalText: '',
                  draftText: '',
                  renderBlocks: [],
                  fullText: '',
                  completed: false,
                  pendingInteraction: null
                })
                .mockResolvedValueOnce({
                  messageId: 'msg-1',
                  text: 'Draft answer',
                  traceText: '💻 shell_command: "git status"',
                  deliverySegments: [
                    {
                      key: 'msg-1:0:process',
                      kind: 'process',
                      text: '💻 shell_command: "git status"',
                      sourceMessageId: 'msg-1'
                    },
                    {
                      key: 'msg-1:1:answer',
                      kind: 'answer',
                      text: 'Draft answer',
                      sourceMessageId: 'msg-1'
                    }
                  ],
                  statusText: 'Running: writing...',
                  finalText: '',
                  draftText: '',
                  renderBlocks: [],
                  fullText: '[Answer]\nDraft answer',
                  completed: false,
                  pendingInteraction: null
                })
                .mockResolvedValue({
                  messageId: 'msg-1',
                  text: 'Draft answer',
                  traceText: '💻 shell_command: "git status"',
                  deliverySegments: [
                    {
                      key: 'msg-1:0:process',
                      kind: 'process',
                      text: '💻 shell_command: "git status"',
                      sourceMessageId: 'msg-1'
                    },
                    {
                      key: 'msg-1:1:answer',
                      kind: 'answer',
                      text: 'Final answer',
                      sourceMessageId: 'msg-1'
                    }
                  ],
                  statusText: 'Running: writing...',
                  finalText: 'Final answer',
                  draftText: '',
                  renderBlocks: [],
                  fullText: '[Answer]\nFinal answer',
                  completed: true,
                  pendingInteraction: null
                })
            }
          })
        } as any,
        bindingStore: bindingStore as any
      })

      await poller.start()

      await vi.waitFor(() => {
        expect(client.sendMessage).toHaveBeenCalledWith(
          {
            chatId: 100,
            messageThreadId: 0
          },
          '💻 shell_command: "git status"',
          undefined,
          { parseMode: 'HTML' }
        )
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)

      await vi.waitFor(() => {
        expect(client.sendMessage).toHaveBeenCalledWith(
          {
            chatId: 100,
            messageThreadId: 0
          },
          'Draft answer',
          undefined,
          { parseMode: 'HTML' }
        )
        expect(bindingStore.rememberRemoteDeliveryState).toHaveBeenCalledWith(
          'telegram:100:0',
          expect.objectContaining({
            sourceMessageId: 'msg-1',
            segments: [
              {
                key: 'msg-1:0:process',
                kind: 'process',
                messageIds: [100],
                lastText: '💻 shell_command: "git status"'
              },
              {
                key: 'msg-1:1:answer',
                kind: 'answer',
                messageIds: [101],
                lastText: 'Draft answer'
              }
            ]
          })
        )
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)

      await vi.waitFor(() => {
        expect(client.editMessageText).not.toHaveBeenCalledWith(
          expect.objectContaining({
            messageId: 100
          })
        )
        expect(client.editMessageText).toHaveBeenCalledWith({
          target: {
            chatId: 100,
            messageThreadId: 0
          },
          messageId: 101,
          text: 'Final answer',
          replyMarkup: undefined,
          parseMode: 'HTML'
        })
        expect(bindingStore.clearRemoteDeliveryState).toHaveBeenCalledWith('telegram:100:0')
      })

      await poller.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  it('keeps the latest answer chunk editable when streamed text exceeds the platform limit', async () => {
    vi.useFakeTimers()

    try {
      const client = createClient()
      const bindingStore = createBindingStore()
      const firstText = 'A'.repeat(4_000)
      const expandedText = 'A'.repeat(4_205)

      client.getUpdates
        .mockResolvedValueOnce([
          {
            update_id: 1,
            message: {
              message_id: 20,
              chat: {
                id: 100,
                type: 'private'
              },
              from: {
                id: 123
              },
              text: 'hello'
            }
          }
        ])
        .mockImplementation(createBlockingUpdates())

      const poller = new TelegramPoller({
        client: client as any,
        parser: {
          parseUpdate: vi.fn().mockReturnValue({
            kind: 'message',
            updateId: 1,
            chatId: 100,
            messageThreadId: 0,
            messageId: 20,
            chatType: 'private',
            fromId: 123,
            text: 'hello',
            command: null
          })
        } as any,
        router: {
          handleMessage: vi.fn().mockResolvedValue({
            replies: [],
            conversation: {
              sessionId: 'session-1',
              eventId: 'msg-1',
              getSnapshot: vi
                .fn()
                .mockResolvedValueOnce({
                  messageId: 'msg-1',
                  text: firstText,
                  traceText: '',
                  statusText: 'Running: writing...',
                  finalText: '',
                  completed: false,
                  pendingInteraction: null
                })
                .mockResolvedValueOnce({
                  messageId: 'msg-1',
                  text: expandedText,
                  traceText: '',
                  statusText: 'Running: writing...',
                  finalText: '',
                  completed: false,
                  pendingInteraction: null
                })
                .mockResolvedValue({
                  messageId: 'msg-1',
                  text: expandedText,
                  traceText: '',
                  statusText: 'Running: writing...',
                  finalText: expandedText,
                  completed: true,
                  pendingInteraction: null
                })
            }
          })
        } as any,
        bindingStore: bindingStore as any
      })

      await poller.start()

      await vi.waitFor(() => {
        expect(client.sendMessage).toHaveBeenCalledWith(
          {
            chatId: 100,
            messageThreadId: 0
          },
          firstText,
          undefined,
          { parseMode: 'HTML' }
        )
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)

      await vi.waitFor(() => {
        expect(client.editMessageText).toHaveBeenCalledWith({
          target: {
            chatId: 100,
            messageThreadId: 0
          },
          messageId: 100,
          text: 'A'.repeat(4_096),
          replyMarkup: undefined,
          parseMode: 'HTML'
        })
        expect(client.sendMessage).toHaveBeenCalledWith(
          {
            chatId: 100,
            messageThreadId: 0
          },
          'A'.repeat(109),
          undefined,
          { parseMode: 'HTML' }
        )
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)

      await vi.waitFor(() => {
        expect(client.deleteMessage).not.toHaveBeenCalled()
      })

      await poller.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  it('preserves message_id 0 slots so a two-chunk answer is not resent at completion', async () => {
    vi.useFakeTimers()

    try {
      const client = createClient()
      client.sendMessage.mockResolvedValueOnce(0).mockResolvedValueOnce(2)
      const bindingStore = createBindingStore()
      const answerText = 'A'.repeat(5_000)

      client.getUpdates
        .mockResolvedValueOnce([
          {
            update_id: 1,
            message: {
              message_id: 20,
              chat: {
                id: 100,
                type: 'private'
              },
              from: {
                id: 123
              },
              text: 'hello'
            }
          }
        ])
        .mockImplementation(createBlockingUpdates())

      const poller = new TelegramPoller({
        client: client as any,
        parser: {
          parseUpdate: vi.fn().mockReturnValue({
            kind: 'message',
            updateId: 1,
            chatId: 100,
            messageThreadId: 0,
            messageId: 20,
            chatType: 'private',
            fromId: 123,
            text: 'hello',
            command: null
          })
        } as any,
        router: {
          handleMessage: vi.fn().mockResolvedValue({
            replies: [],
            conversation: {
              sessionId: 'session-1',
              eventId: 'msg-1',
              getSnapshot: vi
                .fn()
                .mockResolvedValueOnce({
                  messageId: 'msg-1',
                  text: answerText,
                  traceText: '',
                  statusText: 'Running: writing...',
                  finalText: '',
                  completed: false,
                  pendingInteraction: null
                })
                .mockResolvedValue({
                  messageId: 'msg-1',
                  text: answerText,
                  traceText: '',
                  statusText: 'Running: writing...',
                  finalText: answerText,
                  completed: true,
                  pendingInteraction: null
                })
            }
          })
        } as any,
        bindingStore: bindingStore as any
      })

      await poller.start()

      await vi.waitFor(() => {
        expect(bindingStore.rememberRemoteDeliveryState).toHaveBeenCalledWith(
          'telegram:100:0',
          expect.objectContaining({
            sourceMessageId: 'msg-1',
            segments: [
              expect.objectContaining({
                messageIds: [0, 2],
                lastText: answerText
              })
            ]
          })
        )
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)

      await vi.waitFor(() => {
        expect(bindingStore.clearRemoteDeliveryState).toHaveBeenCalledWith('telegram:100:0')
      })

      expect(bindingStore.rememberRemoteDeliveryState).toHaveBeenLastCalledWith(
        'telegram:100:0',
        expect.objectContaining({
          sourceMessageId: 'msg-1',
          segments: [
            expect.objectContaining({
              messageIds: [0, 2],
              lastText: answerText
            })
          ]
        })
      )
      expect(client.sendMessage).toHaveBeenCalledTimes(2)
      expect(client.sendMessage.mock.calls.map(([, text]) => text)).toEqual([
        'A'.repeat(4_096),
        'A'.repeat(904)
      ])
      expect(client.editMessageText).not.toHaveBeenCalled()

      await poller.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  it('waits with a message that disappears when the closing fence is complete', async () => {
    vi.useFakeTimers()

    try {
      const code = `\`\`\`\`\n${'a'.repeat(4_085)}`
      const run = async (texts: string[]) => {
        const client = createClient()
        const getSnapshot = vi.fn()
        for (const [index, text] of texts.entries()) {
          const completed = index === texts.length - 1
          getSnapshot.mockResolvedValueOnce({
            messageId: 'msg-1',
            text,
            traceText: '',
            statusText: 'Running: writing...',
            finalText: completed ? text : '',
            completed,
            pendingInteraction: null
          })
        }
        client.getUpdates
          .mockResolvedValueOnce([{ update_id: 1 }])
          .mockImplementation(createBlockingUpdates())
        const poller = new TelegramPoller({
          client: client as any,
          parser: {
            parseUpdate: vi.fn().mockReturnValue({
              kind: 'message',
              updateId: 1,
              chatId: 100,
              messageThreadId: 0,
              messageId: 20,
              chatType: 'private',
              fromId: 123,
              text: 'hello',
              command: null
            })
          } as any,
          router: {
            handleMessage: vi.fn().mockResolvedValue({
              replies: [],
              conversation: { sessionId: 'session-1', eventId: 'msg-1', getSnapshot }
            })
          } as any,
          bindingStore: createBindingStore() as any
        })

        await poller.start()
        await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS * texts.length)
        expect(getSnapshot).toHaveBeenCalledTimes(texts.length)
        await poller.stop()
        return client.sendMessage.mock.calls.map(([, text]) => text as string)
      }

      const partial = `${code}\n\n\n\n\`\`\``
      expect(await run([partial, `${partial}\``])).toHaveLength(1)

      const sent = await run([partial, partial])
      expect(sent).toHaveLength(2)
      expect(sent[1]).toContain('```')
    } finally {
      vi.useRealTimers()
    }
  })

  it('ignores not-modified errors from plain edit fallback', async () => {
    const client = createClient()
    client.editMessageText
      .mockRejectedValueOnce(new TelegramApiRequestError("Bad Request: can't parse entities", 400))
      .mockRejectedValueOnce(
        new TelegramApiRequestError(
          'Bad Request: message is not modified: specified new message content and reply markup are exactly the same as a current content and reply markup of the message',
          400
        )
      )
    client.getUpdates
      .mockResolvedValueOnce([
        {
          update_id: 2,
          callback_query: {
            id: 'callback-1',
            from: {
              id: 123
            },
            data: 'model:menu-token:p:0',
            message: {
              message_id: 30,
              chat: {
                id: 100,
                type: 'private'
              }
            }
          }
        }
      ])
      .mockImplementation(createBlockingUpdates())

    const poller = new TelegramPoller({
      client: client as any,
      parser: {
        parseUpdate: vi.fn().mockReturnValue({
          kind: 'callback_query',
          updateId: 2,
          chatId: 100,
          messageThreadId: 0,
          messageId: 30,
          chatType: 'private',
          fromId: 123,
          callbackQueryId: 'callback-1',
          data: 'model:menu-token:p:0'
        })
      } as any,
      router: {
        handleMessage: vi.fn().mockResolvedValue({
          replies: [],
          outboundActions: [
            {
              type: 'editMessageText',
              messageId: 30,
              text: '**fallback**',
              replyMarkup: null
            }
          ],
          callbackAnswer: {
            text: 'Choose a model'
          }
        })
      } as any,
      bindingStore: {
        getPollOffset: vi.fn().mockReturnValue(0),
        setPollOffset: vi.fn(),
        getEndpointKey: vi.fn().mockReturnValue('telegram:100:0'),
        getTelegramConfig: vi.fn().mockReturnValue({
          streamMode: 'draft'
        })
      } as any
    })

    await poller.start()

    await vi.waitFor(() => {
      expect(client.editMessageText).toHaveBeenCalledTimes(2)
    })
    expect(client.editMessageText).toHaveBeenNthCalledWith(1, {
      target: {
        chatId: 100,
        messageThreadId: 0
      },
      messageId: 30,
      text: '<b>fallback</b>',
      replyMarkup: undefined,
      parseMode: 'HTML'
    })
    expect(client.editMessageText).toHaveBeenNthCalledWith(2, {
      target: {
        chatId: 100,
        messageThreadId: 0
      },
      messageId: 30,
      text: '**fallback**',
      replyMarkup: undefined
    })

    await poller.stop()
  })

  it.each(['succeeds', 'fails'])('delivers once when the prompt edit %s', async (outcome) => {
    const client = createClient()
    const bindingStore = createBindingStore()
    const deferred = createDeferred<RemoteCommandRouteContinuation>()
    if (outcome === 'fails') {
      client.editMessageText.mockRejectedValueOnce(
        new TelegramApiRequestError('Bad Request: message to edit not found', 400)
      )
    }
    const handleMessage = vi.fn().mockResolvedValue({
      replies: [],
      callbackAnswer: { text: 'Processing response...' },
      deferred: deferred.promise
    })
    client.getUpdates
      .mockResolvedValueOnce([
        {
          update_id: 2,
          callback_query: {
            id: 'callback-1',
            from: {
              id: 123
            },
            data: 'pending:token:allow',
            message: {
              message_id: 30,
              chat: {
                id: 100,
                type: 'private'
              }
            }
          }
        }
      ])
      .mockImplementation(createBlockingUpdates())

    const poller = new TelegramPoller({
      client: client as any,
      parser: {
        parseUpdate: vi.fn().mockReturnValue({
          kind: 'callback_query',
          updateId: 2,
          chatId: 100,
          messageThreadId: 0,
          messageId: 30,
          chatType: 'private',
          fromId: 123,
          callbackQueryId: 'callback-1',
          data: 'pending:token:allow'
        })
      } as any,
      router: { handleMessage } as any,
      bindingStore: bindingStore as any
    })

    await poller.start()
    await vi.waitFor(() => {
      expect(client.answerCallbackQuery).toHaveBeenCalledWith(
        expect.objectContaining({ callbackQueryId: 'callback-1', text: 'Processing response...' })
      )
    })
    expect(client.editMessageText).not.toHaveBeenCalled()
    expect(client.sendMessage).not.toHaveBeenCalled()

    deferred.resolve({
      outboundActions: [
        {
          type: 'editMessageText',
          messageId: 30,
          text: 'Permission handled.\nApproved. Continuing...',
          replyMarkup: null
        }
      ],
      conversation: {
        sessionId: 'session-1',
        eventId: 'msg-1',
        getSnapshot: vi.fn().mockResolvedValue({
          messageId: 'msg-1',
          text: 'Done',
          finalText: 'Done',
          completed: true,
          pendingInteraction: null
        })
      }
    })

    await vi.waitFor(() => {
      expect(client.sendMessage).toHaveBeenCalledWith(
        {
          chatId: 100,
          messageThreadId: 0
        },
        'Done',
        undefined,
        { parseMode: 'HTML' }
      )
    })

    await poller.stop()
    expect(client.editMessageText).toHaveBeenCalledTimes(1)
    expect(client.sendMessage).toHaveBeenCalledTimes(1)
    expect(handleMessage).toHaveBeenCalledTimes(1)
  })
})
