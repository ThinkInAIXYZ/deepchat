import { WeixinIlinkClient } from '@/remote/channels/weixinIlink/weixinIlinkClient'
import { WeixinIlinkRuntime } from '@/remote/channels/weixinIlink/weixinIlinkRuntime'
import type { RemoteGeneratedImageAsset, WeixinIlinkInboundMessage } from '@/remote/types'

describe('WeixinIlinkRuntime', () => {
  const createRuntime = (
    overrides: Partial<ConstructorParameters<typeof WeixinIlinkRuntime>[0]> = {}
  ) =>
    new WeixinIlinkRuntime({
      accountId: 'wx-account-1',
      ownerUserId: 'owner-1',
      baseUrl: 'https://ilinkai.weixin.qq.com',
      client: {} as any,
      parser: {} as any,
      router: {} as any,
      bindingStore: {} as any,
      logger: {
        info: vi.fn(),
        error: vi.fn()
      },
      ...overrides
    })

  const createInboundMessage = (
    overrides: Partial<WeixinIlinkInboundMessage> = {}
  ): WeixinIlinkInboundMessage => ({
    kind: 'message',
    accountId: 'wx-account-1',
    userId: 'wx-user-1',
    text: 'hello',
    messageId: 'wx-message-1',
    contextToken: 'ctx-1',
    command: null,
    createdAt: null,
    attachments: [],
    ...overrides
  })

  it.each([{ ret: 1 }, { errcode: -14 }])(
    'rejects failed iLink text delivery on HTTP 200 with %j',
    async (failure) => {
      const client = new WeixinIlinkClient({
        accountId: 'account',
        botToken: 'token',
        baseUrl: 'https://example.test'
      })
      const fetch = vi.spyOn(globalThis, 'fetch').mockResolvedValue(Response.json(failure))
      try {
        await expect(client.sendTextMessage({ toUserId: 'user', text: 'Pending' })).rejects.toThrow(
          'sendMessage failed'
        )
      } finally {
        fetch.mockRestore()
      }
    }
  )

  it('keeps permission codes and commands out of inbound and /pending traces', async () => {
    const logger = { info: vi.fn(), error: vi.fn() }
    const sendTextMessage = vi.fn()
    const reply = 'Command: git status\nReply with ALLOW 123456ABCD'
    const runtime = createRuntime({
      logger,
      client: {
        getUpdates: vi
          .fn()
          .mockResolvedValueOnce({ msgs: [{}, {}] })
          .mockReturnValue(new Promise(() => {})),
        sendTextMessage
      } as any,
      parser: {
        parseMessage: vi
          .fn()
          .mockReturnValueOnce(createInboundMessage({ text: 'ALLOW 123456ABCD' }))
          .mockReturnValueOnce(
            createInboundMessage({
              messageId: 'next',
              text: '/pending',
              command: { name: 'pending', args: '' }
            })
          )
      } as any,
      bindingStore: { getWeixinIlinkAccount: () => null } as any,
      router: { handleMessage: vi.fn().mockResolvedValue({ replies: [reply] }) } as any
    })
    vi.stubEnv('DEEPCHAT_WEIXIN_TRACE', '1')
    try {
      await runtime.start()
      await vi.waitFor(() => expect(sendTextMessage).toHaveBeenCalledTimes(2))
      expect(logger.info).toHaveBeenCalled()
      expect(JSON.stringify(logger.info.mock.calls)).not.toMatch(/123456ABCD|git status/)
    } finally {
      await runtime.stop()
      vi.unstubAllEnvs()
    }
  })

  it('delivers the pending command with its reply code when a turn pauses', async () => {
    const sendTextMessage = vi.fn()
    const runtime = createRuntime({
      client: { sendTextMessage } as any,
      bindingStore: {
        getRemoteDeliveryState: () => null,
        clearRemoteDeliveryState: vi.fn()
      } as any
    })
    ;(runtime as any).started = true
    await (runtime as any).deliverConversation(
      createInboundMessage(),
      { userId: 'wx-user-1', contextToken: 'ctx-1' },
      {
        getSnapshot: async () => ({
          completed: true,
          text: '',
          traceText: '',
          fullText: '',
          messageId: 'assistant-message',
          deliverySegments: [],
          finalText: '',
          pendingInteraction: {
            type: 'permission',
            messageId: 'assistant-message',
            toolCallId: 'call',
            toolName: 'exec',
            toolArgs: '{}',
            permission: { command: 'git status' }
          }
        })
      },
      0
    )
    expect(sendTextMessage).toHaveBeenCalledWith(
      expect.objectContaining({
        text: expect.stringMatching(/Command: git status[\s\S]+ALLOW ([A-F0-9]{10}) or DENY \1/)
      })
    )
  })

  it('skips terminal delivery when the final text matches the last answer segment', () => {
    const runtime = createRuntime()
    const segments = [
      {
        key: 'assistant-message:answer',
        kind: 'answer' as const,
        text: 'Final answer',
        sourceMessageId: 'assistant-message'
      }
    ]

    const nextSegments = (runtime as any).appendTerminalDeliverySegment(
      segments,
      'assistant-message',
      'Final answer'
    )

    expect(nextSegments).toEqual(segments)
  })

  it('sends generated images from completed conversation snapshots', async () => {
    const generatedImage: RemoteGeneratedImageAsset = {
      key: 'assistant-message:0:image',
      path: '/tmp/generated.png',
      mimeType: 'image/png',
      filename: 'generated.png',
      sourceMessageId: 'assistant-message'
    }
    const client = {
      sendTextMessage: vi.fn().mockResolvedValue(undefined),
      sendImageMessage: vi.fn().mockResolvedValue(undefined)
    }
    const bindingStore = {
      getRemoteDeliveryState: vi.fn().mockReturnValue(null),
      rememberRemoteDeliveryState: vi.fn(),
      clearRemoteDeliveryState: vi.fn()
    }
    const runtime = createRuntime({
      client: client as any,
      bindingStore: bindingStore as any
    })
    ;(runtime as any).started = true

    await (runtime as any).deliverConversation(
      createInboundMessage(),
      {
        userId: 'wx-user-1',
        contextToken: 'ctx-1'
      },
      {
        sessionId: 'session-1',
        eventId: 'assistant-message',
        getSnapshot: vi.fn().mockResolvedValue({
          messageId: 'assistant-message',
          text: '',
          traceText: '',
          deliverySegments: [],
          finalText: '',
          fullText: '',
          generatedImages: [generatedImage],
          completed: true,
          pendingInteraction: null
        })
      },
      0
    )

    expect(client.sendTextMessage).not.toHaveBeenCalled()
    expect(client.sendImageMessage).toHaveBeenCalledWith({
      toUserId: 'wx-user-1',
      contextToken: 'ctx-1',
      imagePath: '/tmp/generated.png',
      mimeType: 'image/png'
    })
  })

  it('delivers the answer of a run that takes longer than five minutes', async () => {
    vi.useFakeTimers()
    try {
      const sendTextMessage = vi.fn()
      const runtime = createRuntime({
        client: { sendTextMessage } as any,
        bindingStore: {
          getRemoteDeliveryState: () => null,
          clearRemoteDeliveryState: vi.fn()
        } as any
      })
      ;(runtime as any).started = true
      const startedAt = Date.now()
      const delivery = (runtime as any).deliverConversation(
        createInboundMessage(),
        { userId: 'wx-user-1', contextToken: 'ctx-1' },
        {
          getSnapshot: async () => {
            const completed = Date.now() - startedAt >= 6 * 60_000
            return {
              completed,
              text: '',
              traceText: '',
              fullText: '',
              messageId: 'assistant-message',
              deliverySegments: [],
              finalText: completed ? 'Final answer' : '',
              pendingInteraction: null
            }
          }
        },
        0
      )
      await vi.advanceTimersByTimeAsync(7 * 60_000)
      await delivery

      expect(sendTextMessage).toHaveBeenCalledTimes(1)
      expect(sendTextMessage.mock.calls[0][0].text).toBe('Final answer')
    } finally {
      vi.useRealTimers()
    }
  })
})
