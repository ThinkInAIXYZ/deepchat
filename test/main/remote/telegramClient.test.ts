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
})
