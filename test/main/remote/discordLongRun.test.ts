import { afterEach, describe, expect, it, vi } from 'vitest'
import { DiscordRuntime } from '@/remote/channels/discord/discordRuntime'

describe('DiscordRuntime', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('delivers the answer of a run that takes longer than five minutes', async () => {
    vi.useFakeTimers()
    const sendMessage = vi.fn().mockResolvedValue('discord-msg-1')
    const runtime = new DiscordRuntime({
      client: { sendMessage },
      bindingStore: {
        getRemoteDeliveryState: () => null,
        rememberRemoteDeliveryState: vi.fn(),
        clearRemoteDeliveryState: vi.fn()
      }
    } as any)
    Object.assign(runtime as any, { runId: 1, started: true, stopRequested: false })
    const startedAt = Date.now()

    const delivery = (runtime as any).deliverConversation(
      { chatType: 'dm', channelId: 'channel-1' },
      {
        sessionId: 'session-1',
        eventId: 'msg-1',
        getSnapshot: async () => {
          const completed = Date.now() - startedAt >= 6 * 60_000
          return {
            messageId: 'msg-1',
            text: '',
            traceText: '',
            deliverySegments: [],
            finalText: completed ? 'Final answer' : '',
            completed,
            pendingInteraction: null
          }
        }
      },
      1
    )
    await vi.advanceTimersByTimeAsync(7 * 60_000)
    await delivery

    expect(sendMessage.mock.calls).toEqual([['channel-1', 'Final answer']])
  })
})
