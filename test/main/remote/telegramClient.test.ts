import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { TelegramClient } from '@/remote/channels/telegram/telegramClient'

describe('TelegramClient', () => {
  beforeEach(() => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        ok: true,
        json: vi.fn().mockResolvedValue({
          ok: true,
          result: {
            message_id: 42
          }
        })
      })
    )
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('sends inline keyboard payloads with sendMessage', async () => {
    const client = new TelegramClient('token')

    const messageId = await client.sendMessage(
      {
        chatId: 100,
        messageThreadId: 0
      },
      'Choose a provider',
      {
        inline_keyboard: [
          [
            {
              text: 'OpenAI',
              callback_data: 'model:menu-token:p:0'
            }
          ]
        ]
      }
    )

    expect(messageId).toBe(42)
    const fetchCall = vi.mocked(fetch).mock.calls[0]
    expect(fetchCall[0]).toContain('/sendMessage')
    expect(JSON.parse(fetchCall[1]!.body as string)).toEqual({
      chat_id: 100,
      message_thread_id: undefined,
      text: 'Choose a provider',
      parse_mode: undefined,
      reply_markup: {
        inline_keyboard: [
          [
            {
              text: 'OpenAI',
              callback_data: 'model:menu-token:p:0'
            }
          ]
        ]
      }
    })
  })

  describe('rate limits', () => {
    const target = { chatId: 100, messageThreadId: 0 }
    const ok = () => ({ ok: true, json: async () => ({ ok: true, result: { message_id: 42 } }) })
    const rateLimited = (retryAfter: number) => ({
      ok: false,
      json: async () => ({
        ok: false,
        error_code: 429,
        description: 'Too Many Requests',
        parameters: { retry_after: retryAfter }
      })
    })

    beforeEach(() => {
      vi.useFakeTimers()
    })

    afterEach(() => {
      vi.useRealTimers()
    })

    it.each([
      ['sendMessage', (client: TelegramClient) => client.sendMessage(target, 'Answer')],
      [
        'editMessageText',
        (client: TelegramClient) =>
          client.editMessageText({ target, messageId: 42, text: 'Longer answer' })
      ]
    ])('waits as long as Telegram asks before it repeats %s', async (_method, send) => {
      vi.mocked(fetch)
        .mockResolvedValueOnce(rateLimited(5) as never)
        .mockResolvedValueOnce(ok() as never)

      const sent = send(new TelegramClient('token'))
      await vi.advanceTimersByTimeAsync(4_999)
      expect(fetch).toHaveBeenCalledTimes(1)
      await vi.advanceTimersByTimeAsync(1)
      await sent
      expect(fetch).toHaveBeenCalledTimes(2)
    })

    it('gives up after three repeats', async () => {
      vi.mocked(fetch).mockResolvedValue(rateLimited(1) as never)

      const sent = expect(
        new TelegramClient('token').sendMessage(target, 'Answer')
      ).rejects.toMatchObject({ code: 429 })
      await vi.advanceTimersByTimeAsync(3_000)
      await sent
      expect(fetch).toHaveBeenCalledTimes(4)
    })

    it('does not repeat a message after it is closed', async () => {
      vi.mocked(fetch).mockResolvedValue(rateLimited(30) as never)
      const client = new TelegramClient('token')

      const sent = expect(client.sendMessage(target, 'Answer')).rejects.toMatchObject({ code: 429 })
      await vi.advanceTimersByTimeAsync(1_000)
      client.close()
      await sent
      expect(vi.getTimerCount()).toBe(0)
      expect(fetch).toHaveBeenCalledTimes(1)
    })

    it('sends nothing new after it is closed during a request', async () => {
      let respond = (_response: never): void => {}
      vi.mocked(fetch).mockReturnValueOnce(new Promise((resolve) => (respond = resolve as never)))
      const client = new TelegramClient('token')

      const first = client.sendMessage(target, 'Part 1')
      client.close()
      respond(ok() as never)
      await expect(first).resolves.toBe(42)
      await expect(client.sendMessage(target, 'Part 2')).rejects.toThrow('closed')
      expect(fetch).toHaveBeenCalledTimes(1)
    })

    it('does not wait for more than a minute', async () => {
      vi.mocked(fetch).mockResolvedValue(rateLimited(600) as never)

      await expect(new TelegramClient('token').sendMessage(target, 'Answer')).rejects.toMatchObject(
        { code: 429, retryAfter: 600 }
      )
      expect(fetch).toHaveBeenCalledTimes(1)
    })
  })
})
