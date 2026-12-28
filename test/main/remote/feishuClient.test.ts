import { Readable } from 'node:stream'
import { beforeEach, describe, expect, it, vi } from 'vitest'

const clientConfigs: unknown[] = []
const wsClientConfigs: unknown[] = []
const wsStart = vi.fn().mockResolvedValue(undefined)
const wsClose = vi.fn()
const register = vi.fn()
const messageResourceGet = vi.fn()
const imageCreate = vi.fn()

vi.mock('fs', async () => {
  const actual = await vi.importActual<typeof import('node:fs')>('node:fs')
  return {
    __esModule: true,
    ...actual,
    default: actual
  }
})

vi.mock('@larksuiteoapi/node-sdk', () => ({
  Domain: {
    Feishu: 'https://open.feishu.cn',
    Lark: 'https://open.larksuite.com'
  },
  AppType: {
    SelfBuild: 'SelfBuild'
  },
  LoggerLevel: {
    info: 'info'
  },
  Client: class MockClient {
    readonly request = vi.fn()
    readonly im = {
      message: {
        reply: vi.fn(),
        create: vi.fn(),
        update: vi.fn()
      },
      messageResource: {
        get: messageResourceGet
      },
      image: {
        create: imageCreate
      }
    }

    constructor(config: unknown) {
      clientConfigs.push(config)
    }
  },
  WSClient: class MockWSClient {
    readonly start = wsStart
    readonly close = wsClose

    constructor(config: unknown) {
      wsClientConfigs.push(config)
    }
  },
  EventDispatcher: class MockEventDispatcher {
    readonly register = register

    constructor(_config: unknown) {}
  }
}))

import { FeishuClient } from '@/remote/channels/feishu/feishuClient'
import { FeishuParser } from '@/remote/channels/feishu/feishuParser'
import { FeishuRuntime } from '@/remote/channels/feishu/feishuRuntime'

describe('FeishuClient', () => {
  beforeEach(() => {
    clientConfigs.length = 0
    wsClientConfigs.length = 0
    wsStart.mockClear()
    wsClose.mockClear()
    register.mockClear()
    messageResourceGet.mockReset()
    imageCreate.mockReset()
  })

  it('loads the image of a rich text message from the SDK stream', async () => {
    messageResourceGet.mockResolvedValue({
      getReadableStream: () => Readable.from([Buffer.from('im'), Buffer.from('age')]),
      writeFile: vi.fn(),
      headers: { 'content-type': 'image/png' }
    })
    const client = new FeishuClient({
      brand: 'feishu',
      appId: 'cli_feishu',
      appSecret: 'secret',
      verificationToken: 'verify',
      encryptKey: 'encrypt'
    })
    let onMessage: Parameters<FeishuClient['startMessageStream']>[0]['onMessage'] | undefined
    vi.spyOn(client, 'probeBot').mockResolvedValue({ openId: 'ou_bot', name: 'Bot' })
    vi.spyOn(client, 'startMessageStream').mockImplementation(async (params) => {
      onMessage = params.onMessage
    })
    const handleMessage = vi.fn().mockResolvedValue({ replies: [] })
    const runtime = new FeishuRuntime({
      client,
      parser: new FeishuParser(),
      router: { handleMessage },
      bindingStore: {}
    } as never)

    await runtime.start()
    await onMessage?.({
      event_id: 'evt-post',
      sender: { sender_id: { open_id: 'ou_user' }, sender_type: 'user' },
      message: {
        message_id: 'om_post',
        create_time: '1',
        chat_id: 'oc_1',
        chat_type: 'p2p',
        message_type: 'post',
        content: JSON.stringify({
          title: '',
          content: [[{ tag: 'text', text: 'please explain' }], [{ tag: 'img', image_key: 'img_1' }]]
        })
      }
    })
    await vi.waitFor(() => expect(handleMessage).toHaveBeenCalled())
    await runtime.stop()

    expect(messageResourceGet).toHaveBeenCalledWith({
      path: { message_id: 'om_post', file_key: 'img_1' },
      params: { type: 'image' }
    })
    expect(handleMessage).toHaveBeenCalledWith(
      expect.objectContaining({
        text: 'please explain',
        allAttachmentsFailed: false,
        attachments: [
          expect.objectContaining({
            data: Buffer.from('image').toString('base64'),
            mediaType: 'image/png'
          })
        ]
      })
    )
  })

  it('creates and updates a CardKit streaming card', async () => {
    const client = new FeishuClient({
      brand: 'feishu',
      appId: 'cli_feishu',
      appSecret: 'secret',
      verificationToken: 'verify',
      encryptKey: 'encrypt'
    })
    ;(client as any).sdk.request
      .mockResolvedValueOnce({
        code: 0,
        data: {
          card_id: 'card_1'
        }
      })
      .mockResolvedValueOnce({
        code: 0,
        data: {}
      })
      .mockResolvedValueOnce({
        code: 0,
        data: {}
      })

    const card = await client.createStreamingCard('')
    await client.updateStreamingCardContent({
      cardId: card.cardId,
      elementId: card.elementId,
      content: 'Hello',
      sequence: 1
    })
    await client.closeStreamingCard(card.cardId, 2)

    expect(card).toEqual({
      cardId: 'card_1',
      elementId: 'md_stream'
    })
    const createRequest = (client as any).sdk.request.mock.calls[0][0]
    expect(createRequest).toEqual(
      expect.objectContaining({
        method: 'POST',
        url: '/open-apis/cardkit/v1/cards',
        data: expect.objectContaining({
          type: 'card_json'
        })
      })
    )
    expect(JSON.parse(createRequest.data.data)).toEqual(
      expect.objectContaining({
        schema: '2.0',
        config: expect.objectContaining({
          streaming_mode: true,
          update_multi: true
        }),
        body: {
          elements: [
            {
              tag: 'markdown',
              content: '',
              element_id: 'md_stream'
            }
          ]
        }
      })
    )
    expect((client as any).sdk.request).toHaveBeenNthCalledWith(2, {
      method: 'PUT',
      url: '/open-apis/cardkit/v1/cards/card_1/elements/md_stream/content',
      data: {
        content: 'Hello',
        sequence: 1
      }
    })
    expect((client as any).sdk.request).toHaveBeenNthCalledWith(3, {
      method: 'PATCH',
      url: '/open-apis/cardkit/v1/cards/card_1/settings',
      data: {
        settings: JSON.stringify({
          config: {
            streaming_mode: false
          }
        }),
        sequence: 2
      }
    })
  })

  it.each([{ chatId: 'oc_1' }, { chatId: 'oc_1', replyToMessageId: 'om_source' }])(
    'adds no code fences to long plain text for %o',
    async (target) => {
      const client = new FeishuClient({
        brand: 'feishu',
        appId: 'cli_feishu',
        appSecret: 'secret',
        verificationToken: 'verify',
        encryptKey: 'encrypt'
      })
      const { create, reply } = (client as any).sdk.im.message
      create.mockResolvedValue({})
      reply.mockResolvedValue({})
      const lines = Array.from({ length: 300 }, (_, index) => `line ${index} ${'x'.repeat(30)}`)
      const text = ['Result:', '```ts', ...lines, '```', 'Done.'].join('\n')

      await client.sendText(target, text)

      const requests = (target.replyToMessageId ? reply : create).mock.calls.map(
        ([request]: any[]) => request.data
      )
      const parts = requests.map((data: any) => JSON.parse(data.content).text)
      expect(requests.every((data: any) => data.msg_type === 'text')).toBe(true)
      expect(parts.length).toBeGreaterThan(1)
      expect(parts.every((part: string) => part.length <= 8_000)).toBe(true)
      expect(parts.join('\n')).toBe(text)

      await client.sendMarkdown({ chatId: 'oc_2' }, text)

      const [markdown] = create.mock.calls
        .map(([request]: any[]) => request.data)
        .filter((data: any) => data.msg_type === 'post')
      expect(JSON.parse(markdown.content).zh_cn.content[0][0].text).toMatch(/\n```$/)
    }
  )

  it('fails fast when CardKit card entity omits message_id', async () => {
    const client = new FeishuClient({
      brand: 'feishu',
      appId: 'cli_feishu',
      appSecret: 'secret',
      verificationToken: 'verify',
      encryptKey: 'encrypt'
    })
    ;(client as any).sdk.im.message.reply.mockResolvedValue({
      data: {
        message_id: '  '
      }
    })
    ;(client as any).sdk.im.message.create.mockResolvedValue({
      data: {}
    })

    await expect(
      client.sendCardEntity(
        {
          chatId: 'oc_1',
          replyToMessageId: 'om_source'
        },
        'card_1'
      )
    ).rejects.toThrow('Feishu CardKit send card entity did not return message_id.')

    await expect(
      client.sendCardEntity(
        {
          chatId: 'oc_1'
        },
        'card_1'
      )
    ).rejects.toThrow('Feishu CardKit send card entity did not return message_id.')
  })

  it('downloads message resource via getReadableStream()', async () => {
    const client = new FeishuClient({
      brand: 'feishu',
      appId: 'cli_feishu',
      appSecret: 'secret',
      verificationToken: 'verify',
      encryptKey: 'encrypt'
    })
    const part1 = Buffer.from('feishu-image-')
    const part2 = Buffer.from('binary-payload')
    messageResourceGet.mockResolvedValue({
      writeFile: vi.fn(),
      getReadableStream: () => Readable.from([part1, part2]),
      headers: {
        'content-type': 'image/png'
      }
    })

    const result = await client.downloadMessageResource({
      messageId: 'om_1',
      fileKey: 'img_v3_1',
      type: 'image'
    })

    expect(result).toEqual({
      data: Buffer.concat([part1, part2]).toString('base64'),
      mediaType: 'image/png'
    })
  })
})
