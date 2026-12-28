import { afterEach, describe, expect, it, vi } from 'vitest'
import { QQBotRuntime } from '@/remote/channels/qqbot/qqbotRuntime'
import {
  QQBOT_REPLY_DEADLINE_MS,
  TELEGRAM_STREAM_POLL_INTERVAL_MS,
  type QQBotInboundMessage,
  type QQBotTransportTarget,
  type RemoteDeliverySegment,
  type RemotePendingInteraction
} from '@/remote/types'

const createRuntime = () => {
  const onFatalError = vi.fn()
  const router = {
    handleMessage: vi.fn()
  }
  const client = {
    sendC2CMessage: vi.fn(),
    sendGroupMessage: vi.fn()
  }
  const bindingStore = {
    rememberRemoteDeliveryState: vi.fn(),
    getRemoteDeliveryState: vi.fn(),
    clearRemoteDeliveryState: vi.fn()
  }

  const runtime = new QQBotRuntime({
    client: client as any,
    parser: {} as any,
    router: router as any,
    bindingStore: bindingStore as any,
    onFatalError
  })

  return {
    runtime,
    router,
    client,
    bindingStore,
    onFatalError
  }
}

const C2C_TARGET: QQBotTransportTarget = {
  chatType: 'c2c',
  openId: 'open-id-1',
  msgId: 'source-msg-1'
}

const GROUP_TARGET: QQBotTransportTarget = {
  chatType: 'group',
  openId: 'group-open-id-1',
  msgId: 'group-source-msg-1'
}

const createInboundMessage = (
  target: QQBotTransportTarget,
  messageSeq: number = 1
): QQBotInboundMessage => ({
  kind: 'message',
  eventId: `${target.chatType}-event-${messageSeq}`,
  chatId: target.openId,
  chatType: target.chatType,
  messageId: target.msgId,
  messageSeq,
  senderUserId: `${target.chatType}-user-1`,
  senderUserName: `${target.chatType}-user`,
  text: 'hello',
  command: null,
  mentionedBot: target.chatType === 'group'
})

const createExecution = (
  snapshots: Array<{
    messageId?: string | null
    completed: boolean
    text?: string
    traceText?: string
    deliverySegments?: RemoteDeliverySegment[]
    fullText?: string
    finalText?: string
    pendingInteraction?: RemotePendingInteraction | null
  }>,
  options?: {
    eventId?: string | null
  }
) => {
  let index = 0
  const normalizedSnapshots = snapshots.map((snapshot) => ({
    messageId: 'assistant-msg-1',
    text: '',
    traceText: '',
    deliverySegments: undefined as RemoteDeliverySegment[] | undefined,
    fullText: snapshot.fullText ?? snapshot.finalText ?? snapshot.text ?? '',
    finalText: snapshot.finalText ?? '',
    completed: snapshot.completed,
    pendingInteraction: snapshot.pendingInteraction ?? null,
    ...snapshot
  }))

  const getSnapshot = vi.fn(
    async () => normalizedSnapshots[Math.min(index++, snapshots.length - 1)]
  )

  return {
    getSnapshot,
    execution: {
      sessionId: 'session-1',
      eventId: options?.eventId ?? 'assistant-msg-1',
      getSnapshot
    }
  }
}

const createProcessSegment = (
  sourceMessageId: string,
  index: number,
  text: string
): RemoteDeliverySegment => ({
  key: `${sourceMessageId}:${index}:process`,
  kind: 'process',
  text,
  sourceMessageId
})

const createAnswerSegment = (
  sourceMessageId: string,
  index: number,
  text: string
): RemoteDeliverySegment => ({
  key: `${sourceMessageId}:${index}:answer`,
  kind: 'answer',
  text,
  sourceMessageId
})

const activateRuntime = (runtime: QQBotRuntime, runId: number = 1): void => {
  ;(runtime as any).runId = runId
  ;(runtime as any).started = true
  ;(runtime as any).stopRequested = false
}

const flushMicrotasks = async (): Promise<void> => {
  await Promise.resolve()
  await Promise.resolve()
}

const createExpectedPayload = (
  target: QQBotTransportTarget,
  msgSeq: number,
  content: string
): Record<string, unknown> =>
  target.chatType === 'c2c'
    ? {
        openId: target.openId,
        msgId: target.msgId,
        msgSeq,
        content
      }
    : {
        groupOpenId: target.openId,
        msgId: target.msgId,
        msgSeq,
        content
      }

afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('QQBotRuntime', () => {
  it.each([
    { target: C2C_TARGET, limit: 4 },
    { target: GROUP_TARGET, limit: 5 }
  ])('keeps the last of $limit replies for the answer', async ({ target, limit }) => {
    const { runtime, client } = createRuntime()
    activateRuntime(runtime)
    const delivered: string[] = []
    const reply = async ({ content }: { content: string }) => {
      if (delivered.length >= limit) {
        throw new Error('40034128')
      }
      delivered.push(content)
      return { id: `reply-${delivered.length}` }
    }
    client.sendC2CMessage.mockImplementation(reply)
    client.sendGroupMessage.mockImplementation(reply)

    const deliverySegments = Array.from({ length: 6 }, (_, step) => [
      createProcessSegment('assistant-msg-1', step * 2, `step ${step + 1}`),
      createAnswerSegment('assistant-msg-1', step * 2 + 1, `note ${step + 1}`)
    ]).flat()
    const { execution } = createExecution([
      { completed: true, deliverySegments, finalText: 'Final answer' }
    ])
    const message = createInboundMessage(target, 2)
    const sendContext = (runtime as any).createSendContext(target, message.messageSeq)
    await (runtime as any).deliverConversation(message, sendContext, execution, 1)

    expect(delivered).toHaveLength(limit)
    expect(delivered.at(-1)).toBe('Final answer')
  })

  it('keeps fallback text when generated images also exist', () => {
    const { runtime } = createRuntime()

    expect(
      (runtime as any).getFinalDeliveryText({
        finalText: '',
        fullText: 'Caption text',
        text: '',
        generatedImages: [{}]
      })
    ).toBe('Caption text')
    expect(
      (runtime as any).getFinalDeliveryText({
        finalText: '',
        fullText: '',
        text: 'Fallback caption',
        generatedImages: [{}]
      })
    ).toBe('Fallback caption')
    expect(
      (runtime as any).getFinalDeliveryText({
        finalText: '',
        fullText: '   ',
        text: '',
        generatedImages: [{}]
      })
    ).toBe('')
  })

  it.each([
    {
      label: 'c2c',
      target: C2C_TARGET,
      message: createInboundMessage(C2C_TARGET, 1),
      getSendMock: (client: ReturnType<typeof createRuntime>['client']) => client.sendC2CMessage
    },
    {
      label: 'group',
      target: GROUP_TARGET,
      message: createInboundMessage(GROUP_TARGET, 3),
      getSendMock: (client: ReturnType<typeof createRuntime>['client']) => client.sendGroupMessage
    }
  ])(
    'waits for completion before sending $label final text',
    async ({ target, message, getSendMock }) => {
      vi.useFakeTimers()

      const { runtime, client, bindingStore } = createRuntime()
      activateRuntime(runtime)
      const sendMock = getSendMock(client)
      sendMock.mockResolvedValue({ id: `${target.chatType}-final-msg` })

      const { execution, getSnapshot } = createExecution([
        {
          completed: false,
          text: 'Draft answer'
        },
        {
          completed: false,
          text: 'Draft answer expanded'
        },
        {
          completed: true,
          text: 'Draft answer expanded',
          fullText: 'Final answer',
          finalText: 'Final answer'
        }
      ])

      const sendContext = (runtime as any).createSendContext(target, message.messageSeq)
      const deliveryPromise = (runtime as any).deliverConversation(
        message,
        sendContext,
        execution,
        1
      )

      await flushMicrotasks()
      expect(getSnapshot).toHaveBeenCalledTimes(1)
      expect(sendMock).not.toHaveBeenCalled()

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
      expect(getSnapshot).toHaveBeenCalledTimes(2)
      expect(sendMock).not.toHaveBeenCalled()

      await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
      await deliveryPromise

      expect(getSnapshot).toHaveBeenCalledTimes(3)
      expect(sendMock).toHaveBeenCalledTimes(1)
      expect(sendMock).toHaveBeenCalledWith(
        createExpectedPayload(target, message.messageSeq, 'Final answer')
      )
      expect(bindingStore.getRemoteDeliveryState).not.toHaveBeenCalled()
      expect(bindingStore.rememberRemoteDeliveryState).not.toHaveBeenCalled()
    }
  )

  it('keeps flushed process state when the source message id changes mid-conversation', async () => {
    vi.useFakeTimers()

    const { runtime, client } = createRuntime()
    activateRuntime(runtime)
    client.sendC2CMessage.mockResolvedValue({ id: 'c2c-msg-1' })

    const initialSourceMessageId = 'assistant-event-1'
    const finalSourceMessageId = 'assistant-msg-1'
    const { execution, getSnapshot } = createExecution(
      [
        {
          messageId: null,
          completed: false,
          text: 'Draft answer',
          deliverySegments: [
            createProcessSegment(initialSourceMessageId, 0, '💻 shell_command: "pwd"'),
            createAnswerSegment(initialSourceMessageId, 1, 'Draft answer')
          ]
        },
        {
          messageId: finalSourceMessageId,
          completed: false,
          text: 'Draft answer expanded',
          deliverySegments: [
            createProcessSegment(finalSourceMessageId, 0, '💻 shell_command: "pwd"'),
            createAnswerSegment(finalSourceMessageId, 1, 'Draft answer expanded')
          ]
        },
        {
          messageId: finalSourceMessageId,
          completed: true,
          text: 'Final answer',
          finalText: 'Final answer',
          fullText: 'Final answer',
          deliverySegments: [
            createProcessSegment(finalSourceMessageId, 0, '💻 shell_command: "pwd"'),
            createAnswerSegment(finalSourceMessageId, 1, 'Final answer')
          ]
        }
      ],
      {
        eventId: initialSourceMessageId
      }
    )

    const message = createInboundMessage(C2C_TARGET, 8)
    const sendContext = (runtime as any).createSendContext(C2C_TARGET, message.messageSeq)
    const deliveryPromise = (runtime as any).deliverConversation(message, sendContext, execution, 1)

    await flushMicrotasks()
    expect(getSnapshot).toHaveBeenCalledTimes(1)
    expect(client.sendC2CMessage).toHaveBeenCalledTimes(1)
    expect(client.sendC2CMessage).toHaveBeenNthCalledWith(
      1,
      createExpectedPayload(C2C_TARGET, 8, '💻 shell_command: "pwd"')
    )

    await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
    expect(getSnapshot).toHaveBeenCalledTimes(2)
    expect(client.sendC2CMessage).toHaveBeenCalledTimes(1)

    await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
    await deliveryPromise

    expect(getSnapshot).toHaveBeenCalledTimes(3)
    expect(client.sendC2CMessage).toHaveBeenCalledTimes(2)
    expect(client.sendC2CMessage).toHaveBeenNthCalledWith(
      2,
      createExpectedPayload(C2C_TARGET, 9, 'Final answer')
    )
  })

  it('flushes the buffered tool batch before timeout text', async () => {
    vi.useFakeTimers()

    const { runtime, client } = createRuntime()
    activateRuntime(runtime)
    client.sendC2CMessage.mockResolvedValue({ id: 'timeout-msg-1' })

    const { execution } = createExecution([
      {
        completed: false,
        deliverySegments: [
          createProcessSegment('assistant-msg-1', 0, '💻 shell_command: "sleep 1"')
        ]
      }
    ])

    const message = createInboundMessage(C2C_TARGET, 2)
    const sendContext = (runtime as any).createSendContext(C2C_TARGET, message.messageSeq)
    const deliveryPromise = (runtime as any).deliverConversation(message, sendContext, execution, 1)

    await flushMicrotasks()
    expect(client.sendC2CMessage).not.toHaveBeenCalled()

    await vi.advanceTimersByTimeAsync(
      QQBOT_REPLY_DEADLINE_MS + TELEGRAM_STREAM_POLL_INTERVAL_MS * 2
    )
    await deliveryPromise

    expect(client.sendC2CMessage).toHaveBeenCalledTimes(2)
    expect(client.sendC2CMessage).toHaveBeenNthCalledWith(
      1,
      createExpectedPayload(C2C_TARGET, 2, '💻 shell_command: "sleep 1"')
    )
    expect(client.sendC2CMessage).toHaveBeenNthCalledWith(
      2,
      createExpectedPayload(
        C2C_TARGET,
        3,
        'The current conversation timed out before finishing. Please try again.'
      )
    )
  })

  it('falls back to legacy trace text snapshots when delivery segments are unavailable', async () => {
    vi.useFakeTimers()

    const { runtime, client } = createRuntime()
    activateRuntime(runtime)
    client.sendC2CMessage.mockResolvedValue({ id: 'legacy-msg-1' })

    const { execution } = createExecution([
      {
        completed: false,
        traceText: '💻 shell_command: "git status"',
        text: ''
      },
      {
        completed: false,
        traceText: '💻 shell_command: "git status"\n📖 read_file: "/tmp/a.md"',
        text: 'Draft answer'
      },
      {
        completed: true,
        traceText: '💻 shell_command: "git status"\n📖 read_file: "/tmp/a.md"',
        text: 'Final answer',
        fullText: 'Final answer',
        finalText: 'Final answer'
      }
    ])

    const message = createInboundMessage(C2C_TARGET, 7)
    const sendContext = (runtime as any).createSendContext(C2C_TARGET, message.messageSeq)
    const deliveryPromise = (runtime as any).deliverConversation(message, sendContext, execution, 1)

    await flushMicrotasks()
    expect(client.sendC2CMessage).not.toHaveBeenCalled()

    await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
    expect(client.sendC2CMessage).toHaveBeenCalledTimes(1)
    expect(client.sendC2CMessage).toHaveBeenNthCalledWith(
      1,
      createExpectedPayload(
        C2C_TARGET,
        7,
        '💻 shell_command: "git status"\n📖 read_file: "/tmp/a.md"'
      )
    )

    await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
    await deliveryPromise

    expect(client.sendC2CMessage).toHaveBeenCalledTimes(2)
    expect(client.sendC2CMessage).toHaveBeenNthCalledWith(
      2,
      createExpectedPayload(C2C_TARGET, 8, 'Final answer')
    )
  })

  it('flushes buffered tool text before sending the internal error reply', async () => {
    vi.useFakeTimers()

    const { runtime, router, client } = createRuntime()
    activateRuntime(runtime)
    vi.spyOn(console, 'error').mockImplementation(() => undefined)
    client.sendC2CMessage.mockResolvedValue({ id: 'internal-error-msg-1' })

    let snapshotCallCount = 0
    const execution = {
      sessionId: 'session-1',
      eventId: 'assistant-msg-1',
      getSnapshot: vi.fn(async () => {
        if (snapshotCallCount === 0) {
          snapshotCallCount += 1
          return {
            messageId: 'assistant-msg-1',
            text: '',
            traceText: '',
            deliverySegments: [
              createProcessSegment('assistant-msg-1', 0, '💻 shell_command: "pwd"')
            ],
            fullText: '',
            finalText: '',
            completed: false,
            pendingInteraction: null
          }
        }

        throw new Error('snapshot failed')
      })
    }

    router.handleMessage.mockResolvedValue({
      replies: [],
      conversation: execution
    })

    const message = createInboundMessage(C2C_TARGET, 6)
    const deliveryPromise = (runtime as any).processInboundMessage(message, 1)

    await flushMicrotasks()
    await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS)
    await deliveryPromise

    expect(router.handleMessage).toHaveBeenCalledWith(message)
    expect(client.sendC2CMessage).toHaveBeenCalledTimes(2)
    expect(client.sendC2CMessage).toHaveBeenNthCalledWith(
      1,
      createExpectedPayload(C2C_TARGET, 6, '💻 shell_command: "pwd"')
    )
    expect(client.sendC2CMessage).toHaveBeenNthCalledWith(
      2,
      createExpectedPayload(
        C2C_TARGET,
        7,
        'An internal error occurred while processing your request.'
      )
    )
  })

  it('emits fatal errors only once across gateway status, callback, and start catch paths', async () => {
    const { runtime, onFatalError } = createRuntime()
    const gateway = (runtime as any).gateway

    gateway.start = vi.fn().mockImplementation(async () => {
      gateway.deps.onStatusChange?.({
        state: 'error',
        lastError: 'fatal qqbot error',
        botUser: null
      })
      gateway.deps.onFatalError?.('fatal qqbot error')
      throw new Error('fatal qqbot error')
    })

    await expect(runtime.start()).rejects.toThrow('fatal qqbot error')
    expect(onFatalError).toHaveBeenCalledTimes(1)
    expect(onFatalError).toHaveBeenCalledWith('fatal qqbot error')

    ;(runtime as any).setStatus({
      state: 'stopped'
    })
    ;(runtime as any).setStatus({
      state: 'error',
      lastError: 'fatal qqbot error again'
    })

    expect(onFatalError).toHaveBeenCalledTimes(2)
    expect(onFatalError).toHaveBeenLastCalledWith('fatal qqbot error again')
  })

  it('delivers the answer of a run that takes longer than five minutes', async () => {
    vi.useFakeTimers()

    const { runtime, client } = createRuntime()
    activateRuntime(runtime)
    client.sendC2CMessage.mockResolvedValue({ id: 'long-run-msg-1' })

    const startedAt = Date.now()
    const { execution } = createExecution([{ completed: false }])
    execution.getSnapshot = vi.fn(async () => {
      const completed = Date.now() - startedAt >= 6 * 60_000
      return {
        messageId: 'assistant-msg-1',
        text: '',
        traceText: '',
        deliverySegments: [],
        statusText: '',
        finalText: completed ? 'Final answer' : '',
        completed,
        pendingInteraction: null
      }
    }) as any

    const message = createInboundMessage(C2C_TARGET, 2)
    const sendContext = (runtime as any).createSendContext(C2C_TARGET, message.messageSeq)
    const deliveryPromise = (runtime as any).deliverConversation(message, sendContext, execution, 1)
    await vi.advanceTimersByTimeAsync(7 * 60_000)
    await deliveryPromise

    expect(client.sendC2CMessage).toHaveBeenCalledTimes(1)
    expect(client.sendC2CMessage).toHaveBeenCalledWith(
      createExpectedPayload(C2C_TARGET, 2, 'Final answer')
    )
  })

  describe('messages that wait in the queue', () => {
    // Runs messages of one chat, all received at t=0, that take the given number of minutes.
    const runQueue = async (minutes: number[]) => {
      vi.useFakeTimers()
      const { runtime, client, router } = createRuntime()
      activateRuntime(runtime)
      ;(runtime as any).deps.parser.parseDispatch = (message: QQBotInboundMessage) => message
      const receivedAt = Date.now()
      const replies: Array<{ msgId: string; minute: number; text: string }> = []
      client.sendC2CMessage.mockImplementation(async (payload: any) => {
        replies.push({
          msgId: payload.msgId,
          minute: Math.floor((Date.now() - receivedAt) / 60_000),
          text: payload.content
        })
        return { id: `reply-${replies.length}` }
      })
      router.handleMessage.mockImplementation(async (message: QQBotInboundMessage) => {
        const startedAt = Date.now()
        const duration = minutes[message.messageSeq - 1] * 60_000
        return {
          replies: [],
          conversation: {
            sessionId: 'session-1',
            eventId: `assistant-${message.messageSeq}`,
            getSnapshot: async () => {
              const completed = Date.now() - startedAt >= duration
              return {
                messageId: `assistant-${message.messageSeq}`,
                text: '',
                traceText: '',
                deliverySegments: [],
                statusText: '',
                finalText: completed ? `Answer ${message.messageSeq}` : '',
                completed,
                pendingInteraction: null
              }
            }
          }
        }
      })

      for (const index of minutes.keys()) {
        await (runtime as any).acceptDispatch(
          createInboundMessage({ ...C2C_TARGET, msgId: `source-msg-${index + 1}` }, index + 1),
          1
        )
      }
      await vi.advanceTimersByTimeAsync(3 * 60 * 60_000)
      return { replies, router }
    }

    it('counts the wait against the reply window', async () => {
      const { replies } = await runQueue([10, 52])

      expect(replies).toEqual([
        { msgId: 'source-msg-1', minute: 10, text: 'Answer 1' },
        { msgId: 'source-msg-2', minute: 55, text: expect.stringContaining('timed out') }
      ])
    })

    it('answers a message that waited but still fits the window', async () => {
      const { replies } = await runQueue([10, 40])

      expect(replies.at(-1)).toEqual({ msgId: 'source-msg-2', minute: 50, text: 'Answer 2' })
    })

    it('does not start a message whose time is up', async () => {
      const { replies, router } = await runQueue([10, 52, 1])

      expect(router.handleMessage).toHaveBeenCalledTimes(2)
      expect(replies.at(-1)).toEqual({
        msgId: 'source-msg-3',
        minute: 55,
        text: expect.stringContaining('timed out')
      })
    })

    it('sends nothing once the window is closed', async () => {
      vi.useFakeTimers()
      const { runtime, client, router } = createRuntime()
      activateRuntime(runtime)

      await (runtime as any).processInboundMessage(
        createInboundMessage(C2C_TARGET),
        1,
        Date.now() - 60 * 60_000
      )

      expect(router.handleMessage).not.toHaveBeenCalled()
      expect(client.sendC2CMessage).not.toHaveBeenCalled()
    })
  })
})
