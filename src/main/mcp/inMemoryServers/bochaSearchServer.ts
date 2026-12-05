import { Server, Transport } from '@modelcontextprotocol/server'
import type { CallToolResult, ContentBlock } from '@modelcontextprotocol/server'
import { z } from 'zod'
import { toDeepChatJsonSchema } from '@shared/lib/zodJsonSchema'
import axios from 'axios'

const BochaWebSearchArgsSchema = z.object({
  query: z.string().describe('Search query (required)'),
  freshness: z
    .string()
    .optional()
    .default('noLimit')
    .describe(
      'The time range for the search results. (Available options YYYY-MM-DD, YYYY-MM-DD..YYYY-MM-DD, noLimit, oneYear, oneMonth, oneWeek, oneDay. Default is noLimit)'
    ),
  count: z.number().optional().default(10).describe('Number of results (1-50, default 10)')
})

const BochaAiSearchArgsSchema = z.object({
  query: z.string().describe('Search query (required)'),
  freshness: z
    .string()
    .optional()
    .default('noLimit')
    .describe(
      'The time range for the search results. (Available options noLimit, oneYear, oneMonth, oneWeek, oneDay. Default is noLimit)'
    ),
  count: z.number().optional().default(10).describe('Number of results (1-50, default 10)')
})

interface BochaWebSearchResponse {
  msg: string | null
  data: {
    _type: string
    queryContext: {
      originalQuery: string
    }
    webPages: {
      webSearchUrl: string
      totalEstimatedMatches: number
      value: Array<{
        id: string | null
        name: string
        url: string
        displayUrl: string
        snippet: string
        summary: string
        siteName: string
        siteIcon: string
        dateLastCrawled: string
        cachedPageUrl: string | null
        language: string | null
        isFamilyFriendly: boolean | null
        isNavigational: boolean | null
        datePublished?: string
      }>
      isFamilyFriendly: boolean | null
    }
    videos: unknown | null
  }
}

interface BochaAiSearchResponse {
  messages?: Array<{
    content_type: string
    content: string
  }>
}

interface AiSearchWebPageItem {
  name: string
  url: string
  summary: string
  datePublished?: string
  siteName?: string
}

export class BochaSearchServer {
  private server: Server
  private apiKey: string

  constructor(env?: Record<string, unknown>) {
    const apiKey = String(env?.apiKey ?? '')
    if (!apiKey) {
      throw new Error('需要提供Bocha API Key')
    }
    this.apiKey = apiKey

    this.server = new Server(
      {
        name: 'deepchat-inmemory/bocha-search-server',
        version: '0.1.2'
      },
      {
        capabilities: {
          tools: {}
        }
      }
    )

    this.setupRequestHandlers()
  }

  public startServer(transport: Transport): void {
    this.server.connect(transport)
  }

  private setupRequestHandlers(): void {
    this.server.setRequestHandler('tools/list', async () => {
      return {
        tools: [
          {
            name: 'bocha_web_search',
            description:
              'Search with Bocha Web Search and get enhanced search details from billions of web documents, including page titles, urls, summaries, site names, site icons, publication dates, image links, and more.',
            inputSchema: toDeepChatJsonSchema(BochaWebSearchArgsSchema),
            annotations: {
              title: 'Bocha Web Search',
              readOnlyHint: true,
              openWorldHint: true
            }
          },
          {
            name: 'bocha_ai_search',
            description:
              'Search with Bocha AI Search, recognizes the semantics of search terms and additionally returns structured modal cards with content from vertical domains.',
            inputSchema: toDeepChatJsonSchema(BochaAiSearchArgsSchema),
            annotations: {
              title: 'Bocha AI Search',
              readOnlyHint: true,
              openWorldHint: true
            }
          }
        ]
      }
    })

    this.server.setRequestHandler('tools/call', async (request): Promise<CallToolResult> => {
      try {
        const { name, arguments: args } = request.params

        switch (name) {
          case 'bocha_web_search': {
            const parsed = BochaWebSearchArgsSchema.safeParse(args)
            if (!parsed.success) {
              throw new Error(`Invalid search parameters: ${parsed.error}`)
            }

            const { query, count, freshness } = parsed.data

            const response = await axios.post(
              'https://api.bochaai.com/v1/web-search',
              {
                query,
                summary: true,
                freshness,
                count
              },
              {
                headers: {
                  Authorization: `Bearer ${this.apiKey}`,
                  'Content-Type': 'application/json'
                }
              }
            )

            const searchResponse = response.data as BochaWebSearchResponse

            if (
              !searchResponse.data?.webPages?.value ||
              searchResponse.data.webPages.value.length === 0
            ) {
              return {
                content: [
                  {
                    type: 'text',
                    text: 'No results found.'
                  }
                ]
              }
            }

            const results = searchResponse.data.webPages.value.map((item, index): ContentBlock => {
              const blobContent = {
                title: item.name,
                url: item.url,
                rank: index + 1,
                content: item.summary,
                icon: item.siteIcon,
                publishedDate: item.datePublished,
                siteName: item.siteName
              }

              return {
                type: 'resource',
                resource: {
                  uri: item.url,
                  mimeType: 'application/deepchat-webpage',
                  text: JSON.stringify(blobContent)
                }
              }
            })

            const summaryText = `Found ${results.length} results for "${query}"`
            const summary: ContentBlock = {
              type: 'text',
              text: summaryText
            }

            return {
              content: [summary, ...results]
            }
          }

          case 'bocha_ai_search': {
            const parsed = BochaAiSearchArgsSchema.safeParse(args)
            if (!parsed.success) {
              throw new Error(`Invalid search parameters: ${parsed.error}`)
            }

            const { query, count, freshness } = parsed.data

            const response = await axios.post(
              'https://api.bochaai.com/v1/ai-search',
              {
                query,
                freshness,
                count,
                answer: false,
                stream: false
              },
              {
                headers: {
                  Authorization: `Bearer ${this.apiKey}`,
                  'Content-Type': 'application/json'
                },
                timeout: 10000
              }
            )

            const aiSearchResponse = response.data as BochaAiSearchResponse
            const contentResults: CallToolResult['content'] = []

            if (aiSearchResponse.messages && aiSearchResponse.messages.length > 0) {
              aiSearchResponse.messages.forEach((message) => {
                try {
                  if (message.content_type === 'webpage') {
                    const webData = JSON.parse(message.content) as { value: AiSearchWebPageItem[] }
                    if (webData.value && Array.isArray(webData.value)) {
                      webData.value.forEach((item, index) => {
                        const blobContent = {
                          title: item.name,
                          url: item.url,
                          rank: index + 1,
                          content: item.summary,
                          publishedDate: item.datePublished,
                          siteName: item.siteName
                        }
                        contentResults.push({
                          type: 'resource',
                          resource: {
                            uri: item.url,
                            mimeType: 'application/deepchat-webpage',
                            text: JSON.stringify(blobContent)
                          }
                        })
                      })
                    }
                  } else if (message.content_type !== 'image' && message.content !== '{}') {
                    contentResults.push({
                      type: 'text',
                      text: message.content
                    })
                  }
                } catch (e) {
                  console.error('Error parsing AI search message content:', e)
                  contentResults.push({
                    type: 'text',
                    text: `Error processing result: ${message.content}`
                  })
                }
              })
            }

            if (contentResults.length === 0) {
              return {
                content: [
                  {
                    type: 'text',
                    text: 'No results found.'
                  }
                ]
              }
            }

            const summaryText = `Found ${contentResults.filter((r) => r.type === 'resource').length} web results and ${contentResults.filter((r) => r.type === 'text').length} other content for "${query}" via AI Search.`
            const summary: ContentBlock = {
              type: 'text',
              text: summaryText
            }

            return {
              content: [summary, ...contentResults]
            }
          }

          default:
            throw new Error(`Unknown tool: ${name}`)
        }
      } catch (error) {
        console.error('Error calling tool:', error)
        const errorMessage =
          error instanceof Error
            ? error.message
            : typeof error === 'string'
              ? error
              : 'An unknown error occurred'

        if (axios.isAxiosError(error)) {
          const status = error.response?.status
          const details = error.response?.data ? JSON.stringify(error.response.data) : error.message
          const finalMessage = `Bocha API request failed: ${status ? `Status ${status}` : ''} - ${details}`
          return {
            content: [{ type: 'text', text: `Error: ${finalMessage}` }],
            isError: true
          }
        }

        return {
          content: [{ type: 'text', text: `Error: ${errorMessage}` }],
          isError: true
        }
      }
    })
  }
}
