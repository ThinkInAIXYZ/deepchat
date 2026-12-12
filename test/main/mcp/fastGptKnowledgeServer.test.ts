import { Client, InMemoryTransport } from '@modelcontextprotocol/client'
import { expect, it, vi } from 'vitest'
import axios from 'axios'
import { FastGptKnowledgeServer } from '@/mcp/inMemoryServers/fastGptKnowledgeServer'

vi.mock('axios', () => ({ default: { post: vi.fn(), isAxiosError: () => false } }))

it('includes both parts of a FastGPT answer and keeps standalone passages', async () => {
  const [local, remote] = InMemoryTransport.createLinkedPair()
  const client = new Client({ name: 'test', version: '1' })
  new FastGptKnowledgeServer({
    configs: [{ apiKey: 'fixture', datasetId: 'books', description: 'Library', enabled: true }]
  }).startServer(remote)
  try {
    await client.connect(local)
    vi.mocked(axios.post).mockResolvedValueOnce({
      data: {
        code: 200,
        data: {
          list: [
            { q: 'When does it open?', a: 'At 10 AM.', sourceName: 'Hours', score: [] },
            { q: 'Closed on Sunday.', a: '', sourceName: 'Weekends', score: [] }
          ]
        }
      }
    })
    const result = await client.callTool({
      name: 'fastgpt_knowledge_search',
      arguments: { query: 'Library hours' }
    })
    const [match] = result.content
    if (match.type !== 'text') throw new Error('Expected FastGPT text')
    expect(match.text).toContain('When does it open?')
    expect(match.text).toContain('At 10 AM.')
    expect(match.text).toContain('Closed on Sunday.')
  } finally {
    await client.close()
  }
})
