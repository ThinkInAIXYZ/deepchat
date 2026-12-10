import { describe, expect, it, vi } from 'vitest'
import { AutoPromptingServer } from '@/mcp/inMemoryServers/autoPromptingServer'

describe('AutoPromptingServer fill_prompt_template', () => {
  it('inserts argument values containing $ sequences verbatim', async () => {
    const server = new AutoPromptingServer({
      getCustomPrompts: vi.fn().mockResolvedValue([
        {
          name: 'explain',
          description: '',
          content: 'Explain {{x}} now',
          parameters: [{ name: 'x', description: '', required: true }]
        }
      ])
    })
    const value = "$$E=mc^2$$ $& $` $'"

    const result = await (server as any).handleToolCall({
      params: {
        name: 'fill_prompt_template',
        arguments: { templateName: 'explain', templateArgs: { x: value } }
      }
    })

    expect(result.content[0].text).toBe(`Explain ${value} now`)
  })
})
