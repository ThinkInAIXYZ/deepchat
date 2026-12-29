import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { DiscordClient } from '@/remote/channels/discord/discordClient'

const jsonResponse = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers })

const rateLimited = (retryAfter: number) =>
  jsonResponse({ message: 'You are being rate limited.', retry_after: retryAfter }, 429)

describe('DiscordClient rate limits', () => {
  const fetchMock = vi.fn()

  beforeEach(() => {
    vi.useFakeTimers()
    fetchMock.mockReset()
    vi.stubGlobal('fetch', fetchMock)
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.useRealTimers()
  })

  it('waits as long as Discord asks and repeats an edit', async () => {
    fetchMock.mockResolvedValueOnce(rateLimited(1.5)).mockResolvedValueOnce(jsonResponse({}))
    const client = new DiscordClient({ botToken: 'token' })

    const edit = client.updateMessage('channel-1', 'message-1', 'THE END')
    await vi.advanceTimersByTimeAsync(1_499)
    expect(fetchMock).toHaveBeenCalledTimes(1)
    await vi.advanceTimersByTimeAsync(1)
    await edit

    expect(fetchMock).toHaveBeenCalledTimes(2)
    expect(fetchMock.mock.calls[1][0]).toBe(fetchMock.mock.calls[0][0])
    expect(fetchMock.mock.calls[1][1].body).toBe(fetchMock.mock.calls[0][1].body)
  })

  it('uses the Retry-After header when the body has no wait time', async () => {
    fetchMock
      .mockResolvedValueOnce(
        new Response('<html>', { status: 429, headers: { 'Retry-After': '2' } })
      )
      .mockResolvedValueOnce(jsonResponse({ id: 'message-1' }))
    const client = new DiscordClient({ botToken: 'token' })

    const sent = client.sendMessage('channel-1', 'hello')
    await vi.advanceTimersByTimeAsync(2_000)

    await expect(sent).resolves.toBe('message-1')
  })

  it('gives up after three repeats', async () => {
    fetchMock.mockImplementation(async () => rateLimited(1))
    const client = new DiscordClient({ botToken: 'token' })

    const sent = expect(client.sendMessage('channel-1', 'hello')).rejects.toMatchObject({
      status: 429,
      message: 'You are being rate limited.'
    })
    await vi.advanceTimersByTimeAsync(3_000)
    await sent

    expect(fetchMock).toHaveBeenCalledTimes(4)
  })

  it('does not repeat a request after it is closed', async () => {
    fetchMock.mockImplementation(async () => rateLimited(30))
    const client = new DiscordClient({ botToken: 'token' })

    const sent = expect(client.sendMessage('channel-1', 'hello')).rejects.toMatchObject({
      status: 429
    })
    await vi.advanceTimersByTimeAsync(1_000)
    client.close()
    await sent

    expect(vi.getTimerCount()).toBe(0)
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })

  it('does not wait more than a minute', async () => {
    fetchMock.mockImplementation(async () => rateLimited(61))
    const client = new DiscordClient({ botToken: 'token' })

    await expect(client.sendMessage('channel-1', 'hello')).rejects.toMatchObject({ status: 429 })
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })
})
