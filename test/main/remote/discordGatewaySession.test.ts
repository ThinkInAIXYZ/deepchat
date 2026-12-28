import { beforeEach, describe, expect, it, vi } from 'vitest'
import { DiscordClient } from '@/remote/channels/discord/discordClient'
import { DiscordGatewaySession } from '@/remote/channels/discord/discordGatewaySession'

describe('DiscordGatewaySession', () => {
  beforeEach(() => {
    vi.useRealTimers()
    vi.clearAllMocks()
  })

  it('does not open a socket after disconnect during gateway discovery', async () => {
    const client = new DiscordClient({ botToken: 'token' })
    const discovery = Promise.withResolvers<Response>()
    const fetch = vi.fn(() => discovery.promise)
    const socket = vi.fn()
    vi.stubGlobal('fetch', fetch)
    vi.stubGlobal('WebSocket', socket)
    const session = new DiscordGatewaySession({
      client,
      onDispatch: vi.fn(),
      onStatusChange: vi.fn()
    })
    try {
      const started = session.start().catch(() => undefined)
      expect(fetch).toHaveBeenCalledOnce()
      client.close()
      const stopped = session.stop()
      discovery.resolve(Response.json({ url: 'wss://gateway.example' }))
      await Promise.all([started, stopped])
      expect(socket).not.toHaveBeenCalled()
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('cancels the reconnect backoff when stop is called', async () => {
    vi.useFakeTimers()

    const onStatusChange = vi.fn()
    const session = new DiscordGatewaySession({
      client: { getGatewayUrl: vi.fn() } as never,
      onDispatch: vi.fn(),
      onStatusChange
    })
    ;(session as never as { startedOnce: boolean }).startedOnce = true
    ;(session as never as { connectOnce: unknown }).connectOnce = vi
      .fn()
      .mockRejectedValue(new Error('transient failure'))

    const connectOnceSpy = (session as never as { connectOnce: ReturnType<typeof vi.fn> })
      .connectOnce
    const startPromise = session.start()
    startPromise.catch(() => undefined)

    await vi.waitFor(() => expect(vi.getTimerCount()).toBe(1))
    expect(onStatusChange).toHaveBeenCalledWith(expect.objectContaining({ state: 'backoff' }))
    expect(connectOnceSpy).toHaveBeenCalledTimes(1)

    await expect(session.stop()).resolves.toBeUndefined()

    await vi.advanceTimersByTimeAsync(120_000)
    expect(connectOnceSpy).toHaveBeenCalledTimes(1)
    expect(vi.getTimerCount()).toBe(0)
  })
})
