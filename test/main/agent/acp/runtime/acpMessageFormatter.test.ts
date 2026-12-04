import { describe, expect, it } from 'vitest'
import { AcpMessageFormatter } from '@/agent/acp/runtime'
import type { ChatMessage } from '@shared/types/core/chat-message'

describe('AcpMessageFormatter', () => {
  it('sends image data blocks only when the agent supports images', () => {
    const formatter = new AcpMessageFormatter()
    const messages = [
      {
        role: 'user',
        content: [
          {
            type: 'image_url',
            image_url: {
              url: 'data:image/png;base64,abc123'
            }
          }
        ]
      }
    ] as ChatMessage[]

    expect(formatter.format(messages, { promptCapabilities: { image: true } }).blocks).toEqual([
      {
        type: 'image',
        data: 'abc123',
        mimeType: 'image/png',
        uri: 'data:image/png;base64,abc123'
      }
    ])

    expect(formatter.format(messages, { promptCapabilities: { image: false } }).blocks).toEqual([
      {
        type: 'resource_link',
        uri: 'data:image/png;base64,abc123',
        name: 'image',
        mimeType: 'image/png'
      }
    ])
  })

})
