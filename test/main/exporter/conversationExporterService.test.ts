import { describe, expect, it, vi } from 'vitest'
import { ConversationExporterService } from '@/exporter'
import type { SQLITE_MESSAGE } from '@shared/types/session'

function createRow(overrides: Partial<SQLITE_MESSAGE>): SQLITE_MESSAGE {
  return {
    id: 'msg-1',
    conversation_id: 'conv-1',
    parent_id: '',
    role: 'user',
    content: JSON.stringify({ text: 'hello', files: [], links: [], search: false, think: false }),
    created_at: 1000,
    order_seq: 1,
    token_count: 0,
    status: 'sent',
    metadata: '{}',
    is_context_edge: 0,
    is_variant: 0,
    ...overrides
  }
}

describe('ConversationExporterService.exportConversation', () => {
  it('handles malformed and null legacy message content without throwing', async () => {
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    try {
      const sqlitePresenter = {
        getConversation: vi.fn(async () => ({
          id: 'conv-1',
          title: 'Test Export',
          createdAt: 1000,
          updatedAt: 2000,
          settings: { modelId: 'gpt-4o', providerId: 'openai' }
        })),
        queryMessages: vi.fn(async () => [
          createRow({ id: 'u-bad', role: 'user', content: '{broken', created_at: 1, order_seq: 1 }),
          createRow({ id: 'u-null', role: 'user', content: 'null', created_at: 2, order_seq: 2 }),
          createRow({
            id: 'a-bad',
            role: 'assistant',
            content: '[broken',
            created_at: 3,
            order_seq: 3
          }),
          createRow({
            id: 'a-obj',
            role: 'assistant',
            content: '{}',
            created_at: 3,
            order_seq: 4
          }),
          createRow({
            id: 'u-ok',
            role: 'user',
            content: JSON.stringify({
              text: 'Valid user prompt',
              files: [],
              links: [],
              search: false,
              think: false
            }),
            created_at: 4,
            order_seq: 5
          }),
          createRow({
            id: 'a-ok',
            role: 'assistant',
            content: JSON.stringify([{ type: 'content', content: 'Valid assistant reply' }]),
            created_at: 5,
            order_seq: 6
          })
        ])
      }

      const settings = {
        getSetting: vi.fn(() => undefined),
        setSetting: vi.fn()
      }

      const service = new ConversationExporterService({
        sqlitePresenter: sqlitePresenter as never,
        settings: settings as never
      })

      const result = await service.exportConversation('conv-1', 'markdown')
      expect(result.filename).toMatch(/\.md$/)
      expect(result.content).toContain('Valid user prompt')
      expect(result.content).toContain('Valid assistant reply')
    } finally {
      errorSpy.mockRestore()
    }
  })
})
