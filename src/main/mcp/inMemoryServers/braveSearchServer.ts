import { Server, Transport } from '@modelcontextprotocol/server'
import type { CallToolResult, ContentBlock } from '@modelcontextprotocol/server'
import { z } from 'zod'
import { toDeepChatJsonSchema } from '@shared/lib/zodJsonSchema'
import axios from 'axios'

const BraveWebSearchArgsSchema = z.object({
  query: z.string().describe('Search query (max 400 chars, 50 words)'),
  count: z.number().optional().default(10).describe('Number of results (1-20, default 10)'),
  offset: z.number().optional().default(0).describe('Pagination offset (max 9, default 0)')
})

const BraveLocalSearchArgsSchema = z.object({
  query: z.string().describe("Local search query (e.g. 'pizza near Central Park')"),
  count: z.number().optional().default(5).describe('Number of results (1-20, default 5)')
})

interface BraveWeb {
  web?: {
    results?: Array<{
      title: string
      description: string
      url: string
      language?: string
      published?: string
      rank?: number
    }>
  }
  locations?: {
    results?: Array<{
      id: string
      title?: string
    }>
  }
}

interface BraveLocation {
  id: string
  title: string
  postal_address?: { displayAddress: string } | null
  contact?: { telephone?: string | null } | null
  rating?: {
    ratingValue?: number
    reviewCount?: number | null
  } | null
  opening_hours?: {
    // One entry per day; a day can have more than one opening period.
    days?: Array<Array<{ abbr_name: string; opens: string; closes: string }>> | null
  } | null
  price_range?: string | null
}

interface BravePoiResponse {
  results?: BraveLocation[] | null
}

interface BraveDescriptionResponse {
  results?: Array<{ id: string; description?: string | null }> | null
}

const RATE_LIMIT = {
  // 1 request per second, plus a margin for network jitter.
  intervalMs: 1100,
  perMonth: 15000
}

export class BraveSearchServer {
  private server: Server
  private apiKey: string
  private monthlyRequestCount = 0
  private nextRequestAt = 0
  private lastTurn: Promise<void> = Promise.resolve()

  constructor(env?: Record<string, unknown>) {
    const apiKey = String(env?.apiKey ?? '')
    if (!apiKey) {
      throw new Error('需要提供Brave API Key')
    }
    this.apiKey = apiKey

    this.server = new Server(
      {
        name: 'deepchat-inmemory/brave-search-server',
        version: '0.1.0'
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

  // Turns run one at a time, so timers that fire late cannot release several requests at once.
  private waitForRateLimit(signal: AbortSignal): Promise<void> {
    const turn = this.lastTurn.then(() => this.takeTurn(signal))
    // A cancelled turn must not fail the ones queued behind it.
    this.lastTurn = turn.catch(() => {})
    return turn
  }

  private async takeTurn(signal: AbortSignal): Promise<void> {
    signal.throwIfAborted()
    if (this.monthlyRequestCount >= RATE_LIMIT.perMonth) {
      throw new Error('限速已超出')
    }

    const waitMs = this.nextRequestAt - performance.now()
    if (waitMs > 0) {
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(resolve, waitMs)
        signal.addEventListener(
          'abort',
          () => {
            clearTimeout(timer)
            reject(signal.reason)
          },
          { once: true }
        )
      })
    }

    // Only reached when the caller is about to send its request.
    this.monthlyRequestCount++
    this.nextRequestAt = performance.now() + RATE_LIMIT.intervalMs
  }

  private async performWebSearch(
    query: string,
    count: number,
    offset: number,
    signal: AbortSignal
  ): Promise<CallToolResult['content']> {
    await this.waitForRateLimit(signal)

    try {
      const response = await axios.get('https://api.search.brave.com/res/v1/web/search', {
        params: {
          q: query,
          count: Math.min(count, 20).toString(),
          offset: offset.toString()
        },
        headers: {
          Accept: 'application/json',
          'Accept-Encoding': 'gzip',
          'X-Subscription-Token': this.apiKey
        },
        signal
      })

      const data = response.data as BraveWeb

      const results = (data.web?.results || []).map((result) => ({
        title: result.title || '',
        description: result.description || '',
        url: result.url || ''
      }))

      return results.map((r, index): ContentBlock => {
        const blobContent = {
          title: r.title,
          url: r.url,
          rank: index + 1,
          content: r.description
        }

        return {
          type: 'resource',
          resource: {
            uri: r.url,
            mimeType: 'application/deepchat-webpage',
            text: JSON.stringify(blobContent)
          }
        }
      })
    } catch (error) {
      const errorMessage = error instanceof Error ? error.message : String(error)
      throw new Error(`Brave Web搜索出错: ${errorMessage}`)
    }
  }

  private async performLocalSearch(
    query: string,
    count: number,
    signal: AbortSignal
  ): Promise<CallToolResult['content']> {
    await this.waitForRateLimit(signal)

    try {
      const webResponse = await axios.get('https://api.search.brave.com/res/v1/web/search', {
        params: {
          q: query,
          search_lang: 'en',
          result_filter: 'locations',
          count: Math.min(count, 20).toString()
        },
        headers: {
          Accept: 'application/json',
          'Accept-Encoding': 'gzip',
          'X-Subscription-Token': this.apiKey
        },
        signal
      })

      const webData = webResponse.data as BraveWeb
      const locationIds =
        webData.locations?.results
          ?.filter((r): r is { id: string; title?: string } => r.id != null)
          .map((r) => r.id) || []

      if (locationIds.length === 0) {
        return await this.performWebSearch(query, count, 0, signal)
      }

      const pois = (await this.getPoisData(locationIds, signal)).results ?? []
      if (pois.length === 0) {
        return await this.performWebSearch(query, count, 0, signal)
      }

      const descriptionsData = await this.getDescriptionsData(locationIds, signal)
      const descriptions = new Map(descriptionsData.results?.map((r) => [r.id, r.description]))

      return pois.map((poi, index): ContentBlock => {
        const hours = (poi.opening_hours?.days ?? [])
          .flat()
          .map((day) => `${day.abbr_name} ${day.opens}-${day.closes}`)
          .join(', ')

        const blobContent = {
          title: poi.title,
          address: poi.postal_address?.displayAddress || 'N/A',
          phone: poi.contact?.telephone || 'N/A',
          rating: `${poi.rating?.ratingValue ?? 'N/A'} (${poi.rating?.reviewCount ?? 0} reviews)`,
          priceRange: poi.price_range || 'N/A',
          hours: hours || 'N/A',
          description: descriptions.get(poi.id) || 'No description available',
          rank: index + 1
        }

        return {
          type: 'resource',
          resource: {
            uri: `brave-local://${poi.id}`,
            mimeType: 'application/deepchat-local-business',
            text: JSON.stringify(blobContent)
          }
        }
      })
    } catch (error) {
      const errorMessage = error instanceof Error ? error.message : String(error)
      throw new Error(`Brave Local搜索出错: ${errorMessage}`)
    }
  }

  private async getPoisData(ids: string[], signal: AbortSignal): Promise<BravePoiResponse> {
    await this.waitForRateLimit(signal)

    const url = new URL('https://api.search.brave.com/res/v1/local/pois')
    ids.filter(Boolean).forEach((id) => url.searchParams.append('ids', id))

    const response = await axios.get(url.toString(), {
      headers: {
        Accept: 'application/json',
        'Accept-Encoding': 'gzip',
        'X-Subscription-Token': this.apiKey
      },
      signal
    })

    if (response.status !== 200) {
      throw new Error(`Brave API错误: ${response.status} ${response.statusText}`)
    }

    return response.data as BravePoiResponse
  }

  private async getDescriptionsData(
    ids: string[],
    signal: AbortSignal
  ): Promise<BraveDescriptionResponse> {
    await this.waitForRateLimit(signal)

    const url = new URL('https://api.search.brave.com/res/v1/local/descriptions')
    ids.filter(Boolean).forEach((id) => url.searchParams.append('ids', id))

    const response = await axios.get(url.toString(), {
      headers: {
        Accept: 'application/json',
        'Accept-Encoding': 'gzip',
        'X-Subscription-Token': this.apiKey
      },
      signal
    })

    if (response.status !== 200) {
      throw new Error(`Brave API错误: ${response.status} ${response.statusText}`)
    }

    return response.data as BraveDescriptionResponse
  }

  private setupRequestHandlers(): void {
    this.server.setRequestHandler('tools/list', async () => {
      return {
        tools: [
          {
            name: 'brave_web_search',
            description:
              'Performs a web search using the Brave Search API, ideal for general queries, news, articles, and online content. ' +
              'Use this for broad information gathering, recent events, or when you need diverse web sources. ' +
              'Supports pagination, content filtering, and freshness controls. ' +
              'Maximum 20 results per request, with offset for pagination. ',
            inputSchema: toDeepChatJsonSchema(BraveWebSearchArgsSchema),
            annotations: {
              title: 'Brave Web Search',
              readOnlyHint: true,
              openWorldHint: true
            }
          },
          {
            name: 'brave_local_search',
            description:
              "Searches for local businesses and places using Brave's Local Search API. " +
              'Best for queries related to physical locations, businesses, restaurants, services, etc. ' +
              'Returns detailed information including:\n' +
              '- Business names and addresses\n' +
              '- Ratings and review counts\n' +
              '- Phone numbers and opening hours\n' +
              "Use this when the query implies 'near me' or mentions specific locations. " +
              'Automatically falls back to web search if no local results are found.',
            inputSchema: toDeepChatJsonSchema(BraveLocalSearchArgsSchema),
            annotations: {
              title: 'Brave Local Search',
              readOnlyHint: true,
              openWorldHint: true
            }
          }
        ]
      }
    })

    this.server.setRequestHandler('tools/call', async (request, ctx): Promise<CallToolResult> => {
      const { signal } = ctx.mcpReq
      try {
        const { name, arguments: args } = request.params

        switch (name) {
          case 'brave_web_search': {
            const parsed = BraveWebSearchArgsSchema.safeParse(args)
            if (!parsed.success) {
              throw new Error(`无效的搜索参数: ${parsed.error}`)
            }

            const { query, count, offset } = parsed.data
            const results = await this.performWebSearch(query, count, offset, signal)

            const summary: ContentBlock = {
              type: 'text',
              text: `为您找到关于"${query}"的${results.length}个结果`
            }

            return {
              content: [summary, ...results]
            }
          }

          case 'brave_local_search': {
            const parsed = BraveLocalSearchArgsSchema.safeParse(args)
            if (!parsed.success) {
              throw new Error(`无效的搜索参数: ${parsed.error}`)
            }

            const { query, count } = parsed.data
            const results = await this.performLocalSearch(query, count, signal)

            const firstResult = results[0]
            const isLocalResults =
              firstResult?.type === 'resource' &&
              firstResult.resource.uri.startsWith('brave-local://')
            const summary: ContentBlock = {
              type: 'text',
              text: isLocalResults
                ? `为您找到关于"${query}"的${results.length}个本地结果`
                : `未找到本地结果，为您转为网络搜索，找到了${results.length}个结果`
            }

            return {
              content: [summary, ...results]
            }
          }

          default:
            throw new Error(`未知工具: ${name}`)
        }
      } catch (error) {
        const errorMessage = error instanceof Error ? error.message : String(error)
        return {
          content: [{ type: 'text', text: `错误: ${errorMessage}` }],
          isError: true
        }
      }
    })
  }
}
