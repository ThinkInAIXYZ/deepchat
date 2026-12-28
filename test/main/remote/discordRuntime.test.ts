import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { TELEGRAM_STREAM_POLL_INTERVAL_MS } from '@/remote/types'

type GatewayDeps = {
  onDispatch: (payload: unknown) => Promise<void>
  onApplicationId: (applicationId: string) => void
}

let gateway: GatewayDeps

vi.mock('@/remote/channels/discord/discordGatewaySession', () => ({
  DiscordGatewaySession: class MockDiscordGatewaySession {
    readonly start = vi.fn(async () => gateway.onApplicationId('app-1'))
    readonly stop = vi.fn().mockResolvedValue(undefined)

    constructor(deps: GatewayDeps) {
      gateway = deps
    }
  }
}))

import { DiscordRuntime } from '@/remote/channels/discord/discordRuntime'

const deliver = async (texts: string[]) => {
  const deliveryStates = new Map<string, unknown>()
  const client = {
    probeBot: vi.fn().mockResolvedValue({ id: 'bot-1', username: 'deepchat' }),
    registerCommands: vi.fn().mockResolvedValue(undefined),
    sendMessage: vi.fn(async () => `message-${client.sendMessage.mock.calls.length}`),
    updateMessage: vi.fn().mockResolvedValue(undefined),
    deleteMessage: vi.fn().mockResolvedValue(undefined)
  } as Record<string, ReturnType<typeof vi.fn>>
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
  const runtime = new DiscordRuntime({
    client: client as any,
    parser: {
      parseDispatch: vi.fn().mockReturnValue({
        kind: 'message',
        eventId: 'evt-1',
        chatId: 'channel-1',
        chatType: 'channel',
        messageId: 'source-1',
        command: null
      })
    } as any,
    router: {
      handleMessage: vi.fn().mockResolvedValue({
        replies: [],
        conversation: { sessionId: 'session-1', eventId: 'msg-1', getSnapshot }
      })
    } as any,
    bindingStore: {
      getRemoteDeliveryState: (key: string) => deliveryStates.get(key) ?? null,
      rememberRemoteDeliveryState: (key: string, state: unknown) => deliveryStates.set(key, state),
      clearRemoteDeliveryState: (key: string) => deliveryStates.delete(key)
    } as any
  })

  await runtime.start()
  await gateway.onDispatch({})
  await vi.advanceTimersByTimeAsync(TELEGRAM_STREAM_POLL_INTERVAL_MS * texts.length * 2)
  expect(getSnapshot).toHaveBeenCalledTimes(texts.length)
  await runtime.stop()
  return {
    sent: client.sendMessage.mock.calls.map(([, text]) => text as string),
    deleted: client.deleteMessage.mock.calls.length
  }
}

describe('DiscordRuntime', () => {
  beforeEach(() => {
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('waits with a message that disappears when the closing fence is complete', async () => {
    const code = `\`\`\`\`\n${'a'.repeat(1_889)}`
    const partial = `${code}\n\n\n\n\`\`\``

    expect(await deliver([partial, `${partial}\``])).toEqual({
      sent: [`${code}\n\`\`\`\``],
      deleted: 0
    })
    expect(await deliver([partial, partial])).toEqual({
      sent: [`${code}\n\`\`\`\``, '````\n\n\n\n```'],
      deleted: 0
    })
  })
})
