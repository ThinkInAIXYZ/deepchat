import { describe, expect, it, vi } from 'vitest'
import { TelegramApiRequestError } from '@/remote/channels/telegram/telegramClient'
import type { RemoteCommandRouteContinuation } from '@/remote/conversation/commandRouter'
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

  it('handles /stop and other chats while an answer is being generated', async () => {
    vi.useFakeTimers()

    const client = createClient()
    const message = (updateId: number, chatId: number, text: string) => ({
      update_id: updateId,
      message: {
        message_id: updateId,
        date: 0,
        text,
        chat: { id: chatId, type: 'private' },
        from: { id: chatId }
      }
    })
    client.getUpdates
      .mockResolvedValueOnce([message(1, 100, 'write a long report')])
      .mockResolvedValueOnce([
        message(2, 100, 'and a summary'),
        message(3, 200, 'hello'),
        message(4, 100, '/stop')
      ])
      .mockImplementation(createBlockingUpdates())

    let generating = true
    const handled: string[] = []
    const router = {
      handleMessage: vi.fn(async (event: any) => {
        handled.push(event.text)
        if (event.command?.name === 'stop') {
          generating = false
          return { replies: ['Stopped the active generation.'] }
        }
        if (event.text !== 'write a long report') {
          return { replies: [`Reply to ${event.text}`] }
        }
        return {
          replies: [],
          conversation: {
            sessionId: 'session-1',
            eventId: 'message-1',
            getSnapshot: async () => ({
              messageId: 'message-1',
              text: '',
              deliverySegments: [],
              finalText: 'Cancelled.',
              completed: !generating,
              pendingInteraction: null
            })
          }
        }
      })
    }
    const bindingStore = {
      ...createBindingStore(),
      getEndpointKey: vi.fn(({ chatId }: { chatId: number }) => `telegram:${chatId}:0`)
    }
    const poller = new TelegramPoller({
      client: client as any,
      parser: new TelegramParser(),
      router: router as any,
      bindingStore: bindingStore as any
    })

    try {
      await poller.start()
      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS * 3)

      // The second message of the busy chat waits for its turn; /stop and the other chat do not.
      expect(handled.slice(0, 3).sort()).toEqual(['/stop', 'hello', 'write a long report'])
      expect(handled[3]).toBe('and a summary')
      expect(client.sendMessage.mock.calls.map(([target]) => target.chatId)).toContain(200)
    } finally {
      generating = false
      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
      await poller.stop()
      vi.useRealTimers()
    }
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
