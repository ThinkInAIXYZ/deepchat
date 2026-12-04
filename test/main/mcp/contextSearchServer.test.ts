import { Client, InMemoryTransport } from '@modelcontextprotocol/client'
import axios from 'axios'
import { afterEach, expect, it, vi } from 'vitest'
import { ContextSearchServer } from '@/mcp/inMemoryServers/contextSearchServer'

afterEach(() => vi.restoreAllMocks())

it.each(['  ', 'YOUR_CONTEXT_API_KEY'])('rejects an unconfigured key at startup', (apiKey) => {
  expect(() => new ContextSearchServer({ apiKey })).toThrow(/API key/)
})

it('returns citations from partial searches and actionable errors from Context.dev', async () => {
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair()
  const client = new Client({ name: 'test', version: '1' })
  new ContextSearchServer({ apiKey: 'test-key' }).startServer(serverTransport)
  await client.connect(clientTransport)
  const search = () => client.callTool({ name: 'context_web_search', arguments: { query: 'docs' } })
  const post = vi.spyOn(axios, 'post')
  try {
    const url = 'https://example.com/docs'
    post.mockResolvedValueOnce({
      data: {
        partial: true,
        results: [{ title: 'Docs', url, highlights: { code: 'SUCCESS', highlights: ['Excerpt'] } }]
      }
    })
    expect((await search()).content).toEqual([
      {
        type: 'resource',
        resource: {
          uri: url,
          mimeType: 'application/deepchat-webpage',
          text: JSON.stringify({ title: 'Docs', url, rank: 1, content: 'Excerpt' })
        }
      }
    ])
    for (const [status, message] of [
      [401, /API key/],
      [402, /credit balance/],
      [429, /wait/i]
    ] as const) {
      post.mockRejectedValueOnce({ isAxiosError: true, response: { status } })
      expect(await search()).toMatchObject({
        isError: true,
        content: [{ type: 'text', text: expect.stringMatching(message) }]
      })
    }
  } finally {
    await client.close()
  }
})
