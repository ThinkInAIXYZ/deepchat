import { Client, InMemoryTransport } from '@modelcontextprotocol/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import axios from 'axios'
import { BraveSearchServer } from '@/mcp/inMemoryServers/braveSearchServer'

vi.mock('axios', () => ({ default: { get: vi.fn() } }))

let client: Client
let requestTimes: number[]

function mockApi(responses: Record<string, unknown[]>) {
  vi.mocked(axios.get).mockImplementation(async (url) => {
    requestTimes.push(Date.now())
    const data = responses[new URL(url).pathname.replace('/res/v1/', '')]?.shift()
    if (!data) throw new Error(`Unexpected request: ${url}`)
    return { status: 200, data }
  })
}

async function searchLocal() {
  const pending = client.callTool({
    name: 'brave_local_search',
    arguments: { query: 'pizza near Central Park' }
  })
  await vi.advanceTimersByTimeAsync(5000)
  return await pending
}

function searchWeb(query: string, signal?: AbortSignal) {
  return client.callTool({ name: 'brave_web_search', arguments: { query } }, { signal })
}

function expectSpacedRequests(count: number) {
  expect(requestTimes).toHaveLength(count)
  for (let i = 1; i < count; i++) {
    expect(requestTimes[i] - requestTimes[i - 1]).toBeGreaterThanOrEqual(1000)
  }
}

beforeEach(async () => {
  vi.useFakeTimers()
  requestTimes = []
  const [local, remote] = InMemoryTransport.createLinkedPair()
  client = new Client({ name: 'test', version: '1' })
  new BraveSearchServer({ apiKey: 'fixture' }).startServer(remote)
  await client.connect(local)
})

afterEach(async () => {
  await client.close()
  vi.useRealTimers()
})

it('returns local business details within the request rate limit', async () => {
  mockApi({
    'web/search': [{ locations: { results: [{ id: 'poi-1', title: 'Pizza Place' }] } }],
    'local/pois': [
      {
        type: 'local_pois',
        results: [
          {
            id: 'poi-1',
            title: 'Pizza Place',
            postal_address: { displayAddress: '1 Main St, New York, NY 10019' },
            contact: { telephone: '+1 212-555-0100' },
            rating: { ratingValue: 4.5, bestRating: 5, reviewCount: 120 },
            opening_hours: {
              days: [
                [{ abbr_name: 'Mon', full_name: 'Monday', opens: '11:00', closes: '22:00' }],
                [
                  { abbr_name: 'Tue', full_name: 'Tuesday', opens: '11:00', closes: '14:00' },
                  { abbr_name: 'Tue', full_name: 'Tuesday', opens: '17:00', closes: '22:00' }
                ]
              ]
            },
            price_range: '$$'
          }
        ]
      }
    ],
    'local/descriptions': [
      {
        type: 'local_descriptions',
        results: [{ type: 'local_description', id: 'poi-1', description: 'Thin-crust pizza.' }]
      }
    ]
  })

  const result = await searchLocal()

  expect(result.isError, JSON.stringify(result.content)).toBeFalsy()
  const place = result.content[1]
  if (place?.type !== 'resource' || !('text' in place.resource)) {
    throw new Error('Expected a local result')
  }
  expect(JSON.parse(place.resource.text)).toEqual({
    title: 'Pizza Place',
    address: '1 Main St, New York, NY 10019',
    phone: '+1 212-555-0100',
    rating: '4.5 (120 reviews)',
    priceRange: '$$',
    hours: 'Mon 11:00-22:00, Tue 11:00-14:00, Tue 17:00-22:00',
    description: 'Thin-crust pizza.',
    rank: 1
  })
  expectSpacedRequests(3)
})

it('falls back to web search when there are no local results', async () => {
  mockApi({
    'web/search': [
      {},
      { web: { results: [{ title: 'Guide', url: 'https://example.com/', description: 'Pizza' }] } }
    ]
  })

  const result = await searchLocal()

  expect(result.isError, JSON.stringify(result.content)).toBeFalsy()
  expect(result.content[1]).toMatchObject({ resource: { uri: 'https://example.com/' } })
  expectSpacedRequests(2)
})

it('falls back to web search when the location details are empty', async () => {
  mockApi({
    'web/search': [
      { locations: { results: [{ id: 'poi-1' }] } },
      { web: { results: [{ title: 'Guide', url: 'https://example.com/', description: 'Pizza' }] } }
    ],
    'local/pois': [{ results: null }],
    'local/descriptions': [{ results: null }]
  })

  const result = await searchLocal()

  expect(result.isError, JSON.stringify(result.content)).toBeFalsy()
  expect(result.content[1]).toMatchObject({ resource: { uri: 'https://example.com/' } })
  expectSpacedRequests(3)
})

it('reports a failed location lookup without requesting descriptions', async () => {
  mockApi({
    'web/search': [{ locations: { results: [{ id: 'poi-1' }] } }],
    'local/descriptions': [{ results: [] }]
  })

  const result = await searchLocal()

  expect(result.isError).toBe(true)
  expectSpacedRequests(2)
})

it('keeps queued requests spaced when their timers fire late', async () => {
  mockApi({ 'web/search': [{}, {}, {}] })

  const pending = Promise.all(['a', 'b', 'c'].map((query) => searchWeb(query)))
  await vi.advanceTimersByTimeAsync(0)
  // Advancing synchronously fires due timers but holds back their continuations,
  // like a blocked event loop.
  vi.advanceTimersByTime(2400)
  await vi.advanceTimersByTimeAsync(5000)
  await pending

  expectSpacedRequests(3)
})

it('skips a queued request that is cancelled', async () => {
  mockApi({ 'web/search': [{}, {}, {}] })
  const controller = new AbortController()

  const first = searchWeb('a')
  const cancelled = expect(searchWeb('b', controller.signal)).rejects.toThrow()
  const last = searchWeb('c')
  await vi.advanceTimersByTimeAsync(100)
  controller.abort()
  await vi.advanceTimersByTimeAsync(5000)
  await Promise.all([first, cancelled, last])

  expectSpacedRequests(2)
  // The last search takes the slot the cancelled one gave up.
  expect(requestTimes[1] - requestTimes[0]).toBeLessThan(2000)
})
