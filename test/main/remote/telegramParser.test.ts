import { describe, expect, it } from 'vitest'
import { TelegramParser } from '@/remote/channels/telegram/telegramParser'

describe('TelegramParser', () => {
  it('parses callback queries from inline keyboards', () => {
    const parser = new TelegramParser()

    const parsed = parser.parseUpdate({
      update_id: 2,
      callback_query: {
        id: 'callback-1',
        from: {
          id: 123
        },
        data: 'model:menu-token:p:0',
        message: {
          message_id: 30,
          chat: {
            id: 100,
            type: 'private'
          }
        }
      }
    })

    expect(parsed).toEqual({
      kind: 'callback_query',
      updateId: 2,
      chatId: 100,
      messageThreadId: 0,
      messageId: 30,
      chatType: 'private',
      fromId: 123,
      callbackQueryId: 'callback-1',
      data: 'model:menu-token:p:0'
    })
  })
})
