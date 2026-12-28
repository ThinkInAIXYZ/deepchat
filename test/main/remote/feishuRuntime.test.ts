import { describe, expect, it, vi } from 'vitest'
import { chunkFeishuText } from '@/remote/channels/feishu/feishuClient'
import { FeishuRuntime } from '@/remote/channels/feishu/feishuRuntime'
import {
  FEISHU_OUTBOUND_TEXT_LIMIT,
  FEISHU_STREAMING_CARD_MAX_MS,
  TELEGRAM_STREAM_POLL_INTERVAL_MS,
  type FeishuInboundMessage
} from '@/remote/types'

const createParsedMessage = (
  overrides: Partial<FeishuInboundMessage> = {}
): FeishuInboundMessage => ({
  kind: 'message' as const,
  eventId: 'evt-1',
  chatId: 'oc_1',
  threadId: null,
  messageId: 'om_1',
  chatType: 'p2p' as const,
  senderOpenId: 'ou_user',
  text: 'hello',
  command: null,
  mentionedBot: false,
  mentions: [],
  attachments: [],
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

const createHarness = async (options?: {
  logger?: { error: (...params: unknown[]) => void }
  enableStreamingCards?: boolean
  onDeliveryError?: (message: string) => void
}) => {
  let onMessage: ((event: unknown) => Promise<void>) | null = null
  const streamHandlers: Array<(event: unknown) => Promise<void>> = []
  let nextMessageId = 1
  const client = {
    probeBot: vi.fn().mockResolvedValue({
      openId: 'ou_bot',
      name: 'DeepChat Bot'
    }),
    startMessageStream: vi
      .fn()
      .mockImplementation(async (params: { onMessage: (event: unknown) => Promise<void> }) => {
        onMessage = params.onMessage
        streamHandlers.push(params.onMessage)
      }),
    stop: vi.fn(),
    sendText: vi.fn().mockImplementation(async () => `om_bot_${nextMessageId++}`),
    updateText: vi.fn().mockResolvedValue(undefined),
    sendMarkdown: vi.fn().mockImplementation(async () => `om_bot_${nextMessageId++}`),
    updateMarkdown: vi.fn().mockResolvedValue(undefined),
    deleteMessage: vi.fn().mockResolvedValue(undefined),
    createStreamingCard: vi.fn().mockResolvedValue({
      cardId: 'card_1',
      elementId: 'md_stream'
    }),
    sendCardEntity: vi.fn().mockImplementation(async () => `om_card_${nextMessageId++}`),
    updateStreamingCardContent: vi.fn().mockResolvedValue(undefined),
    closeStreamingCard: vi.fn().mockResolvedValue(undefined),
    downloadMessageResource: vi.fn().mockResolvedValue({
      data: Buffer.from('file').toString('base64'),
      mediaType: 'text/plain'
    }),
    sendCard: vi.fn().mockResolvedValue(undefined),
    addReaction: vi.fn().mockResolvedValue('reaction_1'),
    removeReaction: vi.fn().mockResolvedValue(undefined)
  }
  const parser = {
    parseEvent: vi.fn((event: { parsed?: FeishuInboundMessage | null }) => event.parsed ?? null)
  }
  const router = {
    handleMessage: vi.fn().mockResolvedValue({
      replies: []
    })
  }
  const deliveryStates = new Map<string, any>()
  const bindingStore = {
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
    })
  }

  const runtime = new FeishuRuntime({
    client: client as any,
    parser: parser as any,
    router: router as any,
    bindingStore: bindingStore as any,
    enableStreamingCards: options?.enableStreamingCards,
    logger: options?.logger,
    onDeliveryError: options?.onDeliveryError
  })
  await runtime.start()

  return {
    runtime,
    client,
    parser,
    router,
    bindingStore,
    onMessage: onMessage!,
    emitMessage: async (event: unknown) => {
      await onMessage?.(event)
    },
    getStreamHandlers: () => [...streamHandlers]
  }
}

const longRun = (durationMs: number) => {
  const startedAt = Date.now()
  return vi.fn(async () => {
    const completed = Date.now() - startedAt >= durationMs
    return {
      messageId: 'msg-1',
      text: '',
      traceText: '',
      deliverySegments: [],
      statusText: 'Running: thinking...',
      finalText: completed ? 'Final answer' : '',
      completed,
      pendingInteraction: null
    }
  })
}

describe('FeishuRuntime', () => {
  it('streams answer text through a CardKit streaming card when enabled', async () => {
    vi.useFakeTimers()

    try {
      const harness = await createHarness({ enableStreamingCards: true })
      harness.router.handleMessage.mockResolvedValue({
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
              completed: true,
              pendingInteraction: null
            })
        }
      })

      await harness.onMessage({
        parsed: createParsedMessage({
          messageId: 'om_stream_card'
        })
      })

      await vi.waitFor(() => {
        expect(harness.client.createStreamingCard).toHaveBeenCalledWith('')
        expect(harness.client.sendCardEntity).toHaveBeenCalledWith(
          {
            chatId: 'oc_1',
            threadId: null,
            replyToMessageId: 'om_stream_card'
          },
          'card_1'
        )
        expect(harness.client.updateStreamingCardContent).toHaveBeenCalledWith({
          cardId: 'card_1',
          elementId: 'md_stream',
          content:
            '**Status**\nRunning: thinking...\n\n**Process**\n💻 shell_command: "git status"',
          sequence: 1
        })
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
      await vi.waitFor(() => {
        expect(harness.client.updateStreamingCardContent).toHaveBeenCalledWith({
          cardId: 'card_1',
          elementId: 'md_stream',
          content:
            '**Status**\nRunning: writing...\n\n**Process**\n💻 shell_command: "git status"\n\n**Answer**\nDraft answer',
          sequence: 2
        })
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
      await vi.waitFor(() => {
        expect(harness.client.updateStreamingCardContent).toHaveBeenCalledWith({
          cardId: 'card_1',
          elementId: 'md_stream',
          content: '**Process**\n💻 shell_command: "git status"\n\n**Answer**\nFinal answer',
          sequence: 3
        })
        expect(harness.client.closeStreamingCard).toHaveBeenCalledWith('card_1', 4)
        expect(harness.client.sendMarkdown).not.toHaveBeenCalled()
        expect(harness.bindingStore.clearRemoteDeliveryState).toHaveBeenCalledWith(
          'feishu:oc_1:root'
        )
      })

      await harness.runtime.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  it('streams answer text beside a persistent trace log', async () => {
    vi.useFakeTimers()

    try {
      const harness = await createHarness()
      harness.router.handleMessage.mockResolvedValue({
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

      await harness.onMessage({
        parsed: createParsedMessage({
          messageId: 'om_incremental'
        })
      })

      await vi.waitFor(() => {
        expect(harness.client.sendMarkdown).toHaveBeenCalledWith(
          {
            chatId: 'oc_1',
            threadId: null,
            replyToMessageId: 'om_incremental'
          },
          '💻 shell_command: "git status"'
        )
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)

      await vi.waitFor(() => {
        expect(harness.client.sendMarkdown).toHaveBeenCalledWith(
          {
            chatId: 'oc_1',
            threadId: null,
            replyToMessageId: 'om_incremental'
          },
          'Draft answer'
        )
        expect(harness.bindingStore.rememberRemoteDeliveryState).toHaveBeenCalledWith(
          'feishu:oc_1:root',
          expect.objectContaining({
            sourceMessageId: 'msg-1',
            segments: [
              {
                key: 'msg-1:0:process',
                kind: 'process',
                messageIds: ['om_bot_1'],
                lastText: '💻 shell_command: "git status"'
              },
              {
                key: 'msg-1:1:answer',
                kind: 'answer',
                messageIds: ['om_bot_2'],
                lastText: 'Draft answer'
              }
            ]
          })
        )
        expect(harness.client.updateMarkdown).toHaveBeenCalledWith('om_bot_2', 'Final answer')
        expect(harness.bindingStore.clearRemoteDeliveryState).toHaveBeenCalledWith(
          'feishu:oc_1:root'
        )
      })

      await harness.runtime.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  it('keeps the latest answer chunk editable when streamed text exceeds the platform limit', async () => {
    vi.useFakeTimers()

    try {
      const harness = await createHarness()
      const firstText = 'A'.repeat(7_900)
      const expandedText = 'A'.repeat(8_205)

      harness.router.handleMessage.mockResolvedValue({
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

      await harness.onMessage({
        parsed: createParsedMessage({
          messageId: 'om_long_answer'
        })
      })

      await vi.waitFor(() => {
        expect(harness.client.sendMarkdown).toHaveBeenCalledWith(
          {
            chatId: 'oc_1',
            threadId: null,
            replyToMessageId: 'om_long_answer'
          },
          firstText
        )
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)

      await vi.waitFor(() => {
        expect(harness.client.updateMarkdown).toHaveBeenCalledWith('om_bot_1', 'A'.repeat(8_000))
        expect(harness.client.sendMarkdown).toHaveBeenCalledWith(
          {
            chatId: 'oc_1',
            threadId: null,
            replyToMessageId: 'om_long_answer'
          },
          'A'.repeat(205)
        )
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)

      await vi.waitFor(() => {
        expect(harness.client.deleteMessage).not.toHaveBeenCalled()
      })

      await harness.runtime.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  it('removes images from a streamed code block that outgrows one message', async () => {
    vi.useFakeTimers()

    try {
      const harness = await createHarness()
      const image = '![x](https://example.org/x)'
      const firstText = `\`\`\`md\n${'a'.repeat(7_960)}\n${image}`
      const fullText = `${firstText}\n${image}\n\`\`\``
      const createSnapshot = (text: string, completed: boolean) => ({
        messageId: 'msg-1',
        text,
        traceText: '',
        deliverySegments: [
          { key: 'msg-1:0:answer', kind: 'answer', text, sourceMessageId: 'msg-1' }
        ],
        statusText: 'Running: writing...',
        finalText: completed ? text : '',
        completed,
        pendingInteraction: null
      })
      harness.router.handleMessage.mockResolvedValue({
        replies: [],
        conversation: {
          sessionId: 'session-1',
          eventId: 'msg-1',
          getSnapshot: vi
            .fn()
            .mockResolvedValueOnce(createSnapshot(firstText, false))
            .mockResolvedValue(createSnapshot(fullText, true))
        }
      })

      await harness.onMessage({
        parsed: createParsedMessage({
          messageId: 'om_streamed_code'
        })
      })

      await vi.waitFor(() => {
        expect(harness.client.sendMarkdown).toHaveBeenCalledWith(expect.anything(), firstText)
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)

      await vi.waitFor(() => {
        expect(harness.client.updateMarkdown).toHaveBeenCalledWith(
          'om_bot_1',
          expect.not.stringContaining('![')
        )
      })
      expect(harness.client.sendMarkdown).toHaveBeenCalledTimes(1)

      await harness.runtime.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  it('sends literal backticks at the end of a code block once the reply is finished', async () => {
    vi.useFakeTimers()

    try {
      const harness = await createHarness()
      const text = `\`\`\`\`\n${'a'.repeat(7_985)}\n  \n \n \n\`\`\``
      const createSnapshot = (completed: boolean) => ({
        messageId: 'msg-1',
        text,
        traceText: '',
        deliverySegments: [
          { key: 'msg-1:0:answer', kind: 'answer', text, sourceMessageId: 'msg-1' }
        ],
        statusText: 'Running: writing...',
        finalText: completed ? text : '',
        completed,
        pendingInteraction: null
      })
      const getSnapshot = vi
        .fn()
        .mockResolvedValueOnce(createSnapshot(false))
        .mockResolvedValueOnce(createSnapshot(false))
        .mockResolvedValue(createSnapshot(true))
      harness.router.handleMessage.mockResolvedValue({
        replies: [],
        conversation: { sessionId: 'session-1', eventId: 'msg-1', getSnapshot }
      })

      await harness.onMessage({
        parsed: createParsedMessage({
          messageId: 'om_literal_backticks'
        })
      })

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
      await vi.waitFor(() => {
        expect(getSnapshot).toHaveBeenCalledTimes(2)
      })
      expect(harness.client.sendMarkdown).toHaveBeenCalledTimes(1)

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
      await vi.waitFor(() => {
        expect(harness.client.sendMarkdown).toHaveBeenCalledTimes(2)
      })
      expect(harness.client.sendMarkdown).toHaveBeenLastCalledWith(
        expect.anything(),
        '````\n \n \n```'
      )

      await harness.runtime.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  it.each([
    ['of a long reply once', `# comment\n${'a'.repeat(8_100)}`, 'om_bot_1', 2],
    ['of a short reply without a message ID', 'code', null, 1]
  ])('sends literal backticks at the end %s', async (_name, code, messageId, sendCount) => {
    vi.useFakeTimers()

    try {
      const harness = await createHarness()
      harness.client.sendMarkdown.mockResolvedValue(messageId)
      const text = `\`\`\`\`\n${code}\n\`\`\``
      const createSnapshot = (completed: boolean) => ({
        messageId: 'msg-1',
        text,
        traceText: '',
        deliverySegments: [
          { key: 'msg-1:0:answer', kind: 'answer', text, sourceMessageId: 'msg-1' }
        ],
        statusText: 'Running: writing...',
        finalText: completed ? text : '',
        completed,
        pendingInteraction: null
      })
      const getSnapshot = vi
        .fn()
        .mockResolvedValueOnce(createSnapshot(false))
        .mockResolvedValue(createSnapshot(true))
      harness.router.handleMessage.mockResolvedValue({
        replies: [],
        conversation: { sessionId: 'session-1', eventId: 'msg-1', getSnapshot }
      })

      await harness.onMessage({
        parsed: createParsedMessage({
          messageId: 'om_literal_backticks'
        })
      })
      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
      await vi.waitFor(() => {
        expect(harness.bindingStore.clearRemoteDeliveryState).toHaveBeenCalled()
      })

      const sent = harness.client.sendMarkdown.mock.calls.map(([, chunk]) => chunk as string)
      expect(sent).toHaveLength(sendCount)
      expect(sent.join('').match(/a|comment|code/g)).toEqual(text.match(/a|comment|code/g))
      expect(sent.at(-1)).toMatch(/\n```$/)
      expect(harness.client.updateMarkdown).not.toHaveBeenCalled()

      await harness.runtime.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  it('preserves null messageId holes so later updates do not target the wrong chunk', async () => {
    vi.useFakeTimers()

    try {
      const harness = await createHarness()
      const firstChunk = 'A'.repeat(FEISHU_OUTBOUND_TEXT_LIMIT)
      const changedMiddleChunk = 'D'.repeat(FEISHU_OUTBOUND_TEXT_LIMIT)
      const initialText =
        firstChunk + 'B'.repeat(FEISHU_OUTBOUND_TEXT_LIMIT) + 'C'.repeat(FEISHU_OUTBOUND_TEXT_LIMIT)
      const updatedText = firstChunk + changedMiddleChunk + 'C'.repeat(FEISHU_OUTBOUND_TEXT_LIMIT)
      const sendResults: Array<string | null> = ['om_bot_1', null, 'om_bot_3']

      harness.client.sendMarkdown.mockImplementation(async () =>
        sendResults.length > 0 ? (sendResults.shift() as string | null) : 'om_bot_4'
      )
      harness.router.handleMessage.mockResolvedValue({
        replies: [],
        conversation: {
          sessionId: 'session-1',
          eventId: 'msg-1',
          getSnapshot: vi
            .fn()
            .mockResolvedValueOnce({
              messageId: 'msg-1',
              text: initialText,
              traceText: '',
              deliverySegments: [
                {
                  key: 'msg-1:0:answer',
                  kind: 'answer',
                  text: initialText,
                  sourceMessageId: 'msg-1'
                }
              ],
              statusText: 'Running: writing...',
              finalText: '',
              completed: false,
              pendingInteraction: null
            })
            .mockResolvedValue({
              messageId: 'msg-1',
              text: updatedText,
              traceText: '',
              deliverySegments: [
                {
                  key: 'msg-1:0:answer',
                  kind: 'answer',
                  text: updatedText,
                  sourceMessageId: 'msg-1'
                }
              ],
              statusText: 'Running: writing...',
              finalText: updatedText,
              completed: true,
              pendingInteraction: null
            })
        }
      })

      await harness.onMessage({
        parsed: createParsedMessage({
          messageId: 'om_hole_alignment'
        })
      })

      await vi.waitFor(() => {
        expect(harness.bindingStore.rememberRemoteDeliveryState).toHaveBeenCalled()
      })

      expect(harness.bindingStore.rememberRemoteDeliveryState.mock.calls[0]).toEqual([
        'feishu:oc_1:root',
        {
          sourceMessageId: 'msg-1',
          segments: [
            {
              key: 'msg-1:0:answer',
              kind: 'answer',
              messageIds: ['om_bot_1', null, 'om_bot_3'],
              lastText: initialText
            }
          ]
        }
      ])

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)

      await vi.waitFor(() => {
        expect(harness.client.updateMarkdown).not.toHaveBeenCalledWith(
          'om_bot_3',
          changedMiddleChunk
        )
      })

      await harness.runtime.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  it('drops duplicate deliveries with the same chatId and messageId', async () => {
    const harness = await createHarness()
    harness.router.handleMessage.mockResolvedValue({
      replies: ['ok']
    })

    await harness.onMessage({
      parsed: createParsedMessage({
        eventId: 'evt-1',
        chatId: 'oc_same',
        messageId: 'om_same'
      })
    })
    await harness.onMessage({
      parsed: createParsedMessage({
        eventId: 'evt-2',
        chatId: 'oc_same',
        messageId: 'om_same'
      })
    })

    await vi.waitFor(() => {
      expect(harness.router.handleMessage).toHaveBeenCalledTimes(1)
      expect(harness.client.sendMarkdown).toHaveBeenCalledTimes(1)
    })

    await harness.runtime.stop()
  })

  it('records handling failures in the status snapshot without stopping the runtime', async () => {
    const harness = await createHarness()
    harness.router.handleMessage.mockRejectedValueOnce(new Error('Insufficient Balance'))

    await harness.emitMessage({
      parsed: createParsedMessage({
        eventId: 'evt-error',
        messageId: 'om-error'
      })
    })

    await vi.waitFor(() => {
      expect(harness.runtime.getStatusSnapshot()).toMatchObject({
        state: 'running',
        lastError: 'Failed to handle inbound message.'
      })
    })

    harness.router.handleMessage.mockResolvedValueOnce({
      replies: ['ok']
    })
    await harness.emitMessage({
      parsed: createParsedMessage({
        eventId: 'evt-recovered',
        messageId: 'om-recovered'
      })
    })

    await vi.waitFor(() => {
      expect(harness.runtime.getStatusSnapshot()).toMatchObject({
        state: 'running',
        lastError: null
      })
    })

    await harness.runtime.stop()
  })

  it('invalidates queued endpoint work from a previous run after restart', async () => {
    const firstRoute = createDeferred<{
      replies: string[]
    }>()
    const harness = await createHarness()
    const handledTexts: string[] = []

    harness.router.handleMessage.mockImplementation(async (message: FeishuInboundMessage) => {
      handledTexts.push(message.text)
      if (message.text === 'A') {
        return await firstRoute.promise
      }

      return {
        replies: [message.text]
      }
    })

    await harness.emitMessage({
      parsed: createParsedMessage({
        eventId: 'evt-a',
        messageId: 'om-a',
        text: 'A'
      })
    })

    await vi.waitFor(() => {
      expect(handledTexts).toEqual(['A'])
    })

    await harness.emitMessage({
      parsed: createParsedMessage({
        eventId: 'evt-b',
        messageId: 'om-b',
        text: 'B'
      })
    })
    await Promise.resolve()

    expect(handledTexts).toEqual(['A'])

    await harness.runtime.stop()
    await harness.runtime.start()

    firstRoute.resolve({
      replies: ['stale-a']
    })
    await Promise.resolve()
    await Promise.resolve()

    expect(handledTexts).toEqual(['A'])
    expect(harness.client.sendMarkdown).not.toHaveBeenCalledWith(expect.anything(), 'stale-a')
    expect(harness.client.sendMarkdown).not.toHaveBeenCalledWith(expect.anything(), 'B')

    await harness.emitMessage({
      parsed: createParsedMessage({
        eventId: 'evt-fresh-after-restart',
        messageId: 'om-fresh-after-restart',
        text: 'fresh'
      })
    })

    await vi.waitFor(() => {
      expect(handledTexts).toEqual(['A', 'fresh'])
      expect(harness.client.sendMarkdown).toHaveBeenCalledWith(
        {
          chatId: 'oc_1',
          threadId: null,
          replyToMessageId: 'om-fresh-after-restart'
        },
        'fresh'
      )
    })

    await harness.runtime.stop()
  })

  it('bypasses the endpoint queue for stop commands', async () => {
    const deferred = createDeferred<{
      messageId: string | null
      text: string
      completed: boolean
      pendingInteraction: null
    }>()
    const harness = await createHarness()

    harness.router.handleMessage.mockImplementation(async (message: FeishuInboundMessage) => {
      if (message.command?.name === 'stop') {
        return {
          replies: ['Stopped the active generation.']
        }
      }

      return {
        replies: [],
        conversation: {
          sessionId: 'session-1',
          eventId: 'msg-1',
          getSnapshot: vi.fn().mockReturnValue(deferred.promise)
        }
      }
    })

    await harness.onMessage({
      parsed: createParsedMessage({
        text: 'hello',
        messageId: 'om_hello'
      })
    })

    await vi.waitFor(() => {
      expect(harness.router.handleMessage).toHaveBeenCalledTimes(1)
    })

    await harness.onMessage({
      parsed: createParsedMessage({
        eventId: 'evt-stop',
        text: '/stop',
        messageId: 'om_stop',
        command: {
          name: 'stop',
          args: ''
        }
      })
    })

    await vi.waitFor(() => {
      expect(harness.client.sendMarkdown).toHaveBeenCalledWith(
        {
          chatId: 'oc_1',
          threadId: null,
          replyToMessageId: 'om_stop'
        },
        'Stopped the active generation.'
      )
    })

    deferred.resolve({
      messageId: 'msg-1',
      text: 'partial output',
      completed: true,
      pendingInteraction: null
    })

    await vi.waitFor(() => {
      expect(harness.client.sendMarkdown).toHaveBeenCalledWith(
        {
          chatId: 'oc_1',
          threadId: null,
          replyToMessageId: 'om_hello'
        },
        'partial output'
      )
    })

    await harness.runtime.stop()
  })

  it.each([true, false])(
    'delivers the answer of a six minute run (streaming cards: %s)',
    async (enableStreamingCards) => {
      vi.useFakeTimers()

      try {
        const harness = await createHarness({ enableStreamingCards })
        harness.router.handleMessage.mockResolvedValue({
          replies: [],
          conversation: {
            sessionId: 'session-1',
            eventId: 'msg-1',
            getSnapshot: longRun(6 * 60_000)
          }
        })

        await harness.onMessage({ parsed: createParsedMessage({ messageId: 'om_long' }) })
        await vi.advanceTimersByTimeAsync(7 * 60_000)

        const sent = enableStreamingCards
          ? harness.client.updateStreamingCardContent.mock.calls.map(([params]) => params.content)
          : harness.client.sendMarkdown.mock.calls.map(([, text]) => text)
        expect(sent.at(-1)).toContain('Final answer')
        expect(sent.join()).not.toContain('timed out')
        await harness.runtime.stop()
      } finally {
        vi.useRealTimers()
      }
    }
  )

  it('does not repeat parts of an answer when a later part fails after the card has expired', async () => {
    vi.useFakeTimers()

    try {
      const harness = await createHarness({ enableStreamingCards: true })
      const finalText = 'A'.repeat(FEISHU_OUTBOUND_TEXT_LIMIT) + 'B'.repeat(1_000)
      const getSnapshot = longRun(20 * 60_000)
      harness.router.handleMessage.mockResolvedValue({
        replies: [],
        conversation: {
          sessionId: 'session-1',
          eventId: 'msg-1',
          getSnapshot: async () => {
            const snapshot = await getSnapshot()
            return { ...snapshot, finalText: snapshot.completed ? finalText : '' }
          }
        }
      })
      // The client splits a long text and fails at the first part that starts with a B.
      const arrived: string[] = []
      let failures = 1
      harness.client.sendMarkdown.mockImplementation(async (_target: unknown, text: string) => {
        for (const part of chunkFeishuText(text)) {
          if (part.startsWith('B') && failures-- > 0) {
            throw new Error('network')
          }
          arrived.push(part)
        }
        return 'om_part'
      })

      await harness.onMessage({ parsed: createParsedMessage({ messageId: 'om_long_parts' }) })
      await vi.advanceTimersByTimeAsync(21 * 60_000)

      expect(arrived.join('')).toBe(finalText)
      expect(harness.client.sendText).not.toHaveBeenCalled()
      await harness.runtime.stop()
    } finally {
      vi.useRealTimers()
    }
  })

  describe('answer in parts after the card has expired', () => {
    const parts = ['A', 'B', 'C'].map((letter) => letter.repeat(FEISHU_OUTBOUND_TEXT_LIMIT))

    const setup = async () => {
      const harness = await createHarness({ enableStreamingCards: true })
      const sendImage = vi.fn().mockResolvedValue('om_image')
      Object.assign(harness.client, { sendImage })
      const getSnapshot = longRun(20 * 60_000)
      harness.router.handleMessage.mockResolvedValue({
        replies: [],
        conversation: {
          sessionId: 'session-1',
          eventId: 'msg-1',
          getSnapshot: async () => {
            const snapshot = await getSnapshot()
            return {
              ...snapshot,
              finalText: snapshot.completed ? parts.join('') : '',
              generatedImages: snapshot.completed ? [{ path: '/tmp/chart.png' }] : []
            }
          }
        }
      })
      await harness.onMessage({ parsed: createParsedMessage({ messageId: 'om_long_missing' }) })
      return { harness, sendImage }
    }

    beforeEach(() => {
      vi.useFakeTimers()
    })

    afterEach(() => {
      vi.useRealTimers()
    })

    it.each(['fails twice', 'is not confirmed'])(
      'sends the rest and names the part that %s',
      async (outcome) => {
        const { harness, sendImage } = await setup()
        const arrived: string[] = []
        harness.client.sendMarkdown.mockImplementation(async (_target: unknown, text: string) => {
          if (text.startsWith('B')) {
            if (outcome === 'fails twice') throw new Error('network')
            return null
          }
          arrived.push(text)
          return 'om_part'
        })

        await vi.advanceTimersByTimeAsync(21 * 60_000)

        expect(arrived).toEqual([parts[0], parts[2]])
        expect(harness.client.sendMarkdown).toHaveBeenCalledTimes(outcome === 'fails twice' ? 4 : 3)
        expect(harness.client.sendText).toHaveBeenCalledOnce()
        expect(harness.client.sendText.mock.calls[0][1]).toContain('Part 2 of 3')
        expect(sendImage).toHaveBeenCalledOnce()
        await harness.runtime.stop()
      }
    )

    it('sends nothing more once the runtime has stopped', async () => {
      const { harness, sendImage } = await setup()
      harness.client.sendMarkdown.mockImplementation(async () => {
        await harness.runtime.stop()
        throw new Error('network')
      })

      await vi.advanceTimersByTimeAsync(21 * 60_000)

      expect(harness.client.sendMarkdown).toHaveBeenCalledOnce()
      expect(harness.client.sendText).not.toHaveBeenCalled()
      expect(sendImage).not.toHaveBeenCalled()
    })
  })

  it('sends the answer as a new message once the streaming card has expired', async () => {
    vi.useFakeTimers()

    try {
      const harness = await createHarness({ enableStreamingCards: true })
      harness.router.handleMessage.mockResolvedValue({
        replies: [],
        conversation: {
          sessionId: 'session-1',
          eventId: 'msg-1',
          getSnapshot: longRun(20 * 60_000)
        }
      })

      await harness.onMessage({ parsed: createParsedMessage({ messageId: 'om_long_card' }) })
      await vi.advanceTimersByTimeAsync(FEISHU_STREAMING_CARD_MAX_MS + 1_000)

      const updates = harness.client.updateStreamingCardContent.mock.calls
      const updateCount = updates.length
      expect(updates.at(-1)?.[0].content).toContain('The answer will follow in a new message.')
      expect(harness.client.closeStreamingCard).toHaveBeenCalledTimes(1)
      expect(harness.client.sendMarkdown).not.toHaveBeenCalled()

      await vi.advanceTimersByTimeAsync(12 * 60_000)

      expect(updates).toHaveLength(updateCount)
      expect(harness.client.closeStreamingCard).toHaveBeenCalledTimes(1)
      expect(harness.client.sendMarkdown).toHaveBeenCalledTimes(1)
      expect(harness.client.sendMarkdown.mock.calls[0][1]).toBe('Final answer')
      await harness.runtime.stop()
    } finally {
      vi.useRealTimers()
    }
  })
})
