import { describe, expect, it } from 'vitest'
import {
  collectVisibleUserMessageText,
  getVisibleUserContentBlocks
} from '@/features/chat-page/model/displayUserMessageText'
import type { DisplayUserMessageContent } from '@/features/chat-page/model/displayMessage'

const createContent = (
  overrides: Partial<DisplayUserMessageContent> = {}
): DisplayUserMessageContent => ({
  text: '',
  files: [],
  links: [],
  search: false,
  think: false,
  ...overrides
})

describe('displayUserMessageText', () => {
  it('projects a persisted session reference for display and search', () => {
    const content = createContent({
      text: 'See ',
      inlineItems: [
        {
          type: 'session',
          offset: 4,
          sessionId: 'source-session',
          title: 'Earlier investigation',
          projectDir: '/workspace',
          tapeIncarnationId: 'tape-1'
        }
      ]
    })

    expect(getVisibleUserContentBlocks(content)).toEqual([
      { type: 'text', content: 'See ' },
      {
        type: 'session',
        sessionId: 'source-session',
        title: 'Earlier investigation',
        projectDir: '/workspace',
        tapeIncarnationId: 'tape-1'
      }
    ])
    expect(collectVisibleUserMessageText(content)).toBe('See Earlier investigation')
  })
})
