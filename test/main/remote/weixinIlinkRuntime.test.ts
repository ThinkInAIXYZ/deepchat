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
})
