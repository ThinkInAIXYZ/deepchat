import { describe, expect, it } from 'vitest'
import {
  buildTelegramFinalText,
  extractTelegramDraftText,
  shouldSendTelegramDraft
} from '@/remote/channels/telegram/telegramOutbound'

describe('telegramOutbound', () => {
  it('skips drafts for reasoning and action-only blocks', () => {
    const blocks = [
      {
        type: 'reasoning_content' as const,
        content: 'hidden reasoning',
        status: 'success' as const,
        timestamp: 1
      },
      {
        type: 'action' as const,
        action_type: 'question_request' as const,
        content: 'Need your answer',
        status: 'pending' as const,
        timestamp: 2,
        extra: {
          needsUserAction: true
        }
      }
    ]

    expect(extractTelegramDraftText(blocks)).toBe('')
    expect(shouldSendTelegramDraft(blocks)).toBe(false)
    expect(buildTelegramFinalText(blocks)).toContain('Need your answer')
  })
})
