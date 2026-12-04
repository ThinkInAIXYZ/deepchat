import { Server, type Transport, type CallToolResult } from '@modelcontextprotocol/server'
import { z } from 'zod'
import { toDeepChatJsonSchema } from '@shared/lib/zodJsonSchema'
import axios from 'axios'

const SearchArgsSchema = z.object({
  query: z
    .string()
    .trim()
    .min(1)
    .refine((query) => [...query].length <= 500)
    .describe('Search query (1–500 characters)'),
  count: z.number().int().min(1).max(100).default(10).describe('Number of results (1–100)')
})

const SearchResponseSchema = z.object({
  results: z.array(
    z.object({
      url: z
        .string()
        .refine((value) => !/[\u0000-\u0020\u007f\\]/.test(value))
        .pipe(z.url())
        .refine((value) => {
          const url = new URL(value)
          return ['https:', 'http:'].includes(url.protocol) && !url.username && !url.password
        }),
      title: z.string(),
      description: z.string().nullish(),
      highlights: z
        .object({ code: z.string().min(1), highlights: z.unknown().optional() })
        .nullish()
    })
  )
})

const failure = (text: string): CallToolResult => ({
  isError: true,
  content: [{ type: 'text', text }]
})

export class ContextSearchServer {
  private server: Server
  private apiKey: string

  constructor(env?: Record<string, unknown>) {
    const apiKey = typeof env?.apiKey === 'string' ? env.apiKey.trim() : ''
    if (!apiKey || apiKey === 'YOUR_CONTEXT_API_KEY') {
      throw new Error('A Context API key is required.')
    }
    this.apiKey = apiKey
    this.server = new Server(
      { name: 'deepchat-inmemory/context-search-server', version: '0.1.0' },
      { capabilities: { tools: {} } }
    )
    this.server.setRequestHandler('tools/list', async () => ({
      tools: [
        {
          name: 'context_web_search',
          description:
            'Search the web with Context.dev and return sources with relevant Highlights.',
          inputSchema: toDeepChatJsonSchema(SearchArgsSchema),
          annotations: { title: 'Context Web Search', readOnlyHint: true, openWorldHint: true }
        }
      ]
    }))
    this.server.setRequestHandler(
      'tools/call',
      async (request, context): Promise<CallToolResult> => {
        if (request.params.name !== 'context_web_search') return failure('Unknown Context tool.')
        const args = SearchArgsSchema.safeParse(request.params.arguments)
        if (!args.success) return failure('Invalid Context search parameters.')

        try {
          const response = await axios.post(
            'https://api.context.dev/v1/web/search',
            {
              query: args.data.query,
              numResults: args.data.count,
              highlightsOptions: { enabled: true }
            },
            {
              headers: {
                Authorization: `Bearer ${this.apiKey}`,
                'Content-Type': 'application/json'
              },
              signal: AbortSignal.any([context.mcpReq.signal, AbortSignal.timeout(30_000)]),
              maxRedirects: 0,
              maxContentLength: 2 * 1024 * 1024
            }
          )
          const parsed = SearchResponseSchema.safeParse(response.data)
          if (!parsed.success) return failure('Invalid Context search response.')

          const content: CallToolResult['content'] = []
          for (const [index, result] of parsed.data.results.slice(0, args.data.count).entries()) {
            let passages: string[] = []
            if (result.highlights?.code === 'SUCCESS') {
              const highlights = result.highlights.highlights
              if (
                !Array.isArray(highlights) ||
                !highlights.every((item) => typeof item === 'string')
              ) {
                return failure('Invalid Context search response.')
              }
              passages = highlights.filter((item) => item.trim())
            }
            content.push({
              type: 'resource',
              resource: {
                uri: result.url,
                mimeType: 'application/deepchat-webpage',
                text: JSON.stringify({
                  title: result.title,
                  url: result.url,
                  rank: index + 1,
                  content: passages.length
                    ? passages.join('\n')
                    : result.description
                      ? `Description: ${result.description}`
                      : 'Highlights unavailable.'
                })
              }
            })
          }
          return {
            content: content.length ? content : [{ type: 'text', text: 'No results found.' }]
          }
        } catch (error) {
          const status = axios.isAxiosError(error) ? error.response?.status : undefined
          switch (status) {
            case 401:
            case 403:
              return failure('Context.dev denied access. Check your API key and its permissions.')
            case 402:
              return failure('Context.dev search credits are exhausted. Check your credit balance.')
            case 429:
              return failure('Context.dev rate limit reached. Wait before retrying.')
            default:
              return failure('Context.dev search failed. Try again later.')
          }
        }
      }
    )
  }

  public startServer(transport: Transport): void {
    this.server.connect(transport)
  }
}
