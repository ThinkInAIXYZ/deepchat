import { EventEmitter } from 'node:events'
import { expect, it } from 'vitest'
import type { JsonValue } from '@shared/contracts/json'
import { DimMethodError } from '@/agent/dim/pluginClient'
import { DimSessionConnection, type DimEvent } from '@/agent/dim/sessionConnection'

it('replays committed history when notifications arrive out of order or miss a fact', async () => {
  const history: DimEvent[] = []
  class Client extends EventEmitter {
    async call<T>(method: string, params: JsonValue = {}): Promise<T> {
      if (method === 'deepchat.host.subscribe') return { watchId: 'watch' } as T
      if (method === 'deepchat.storage.history') {
        const { after } = params as { after: string }
        return {
          through: history.at(-1)?.sequence ?? 0,
          events: history.filter((event) => BigInt(event.sequence) > BigInt(after))
        } as T
      }
      return {} as T
    }
  }
  const client = new Client()
  const consumed: string[] = []
  const errors: unknown[] = []
  const reader = new DimSessionConnection(
    client,
    { sessionId: 'session', branchId: 'main' },
    (event) => {
      consumed.push(event.id)
    },
    (error) => errors.push(error)
  )
  await reader.start()
  history.push(
    ...[1, 2, 3].map((sequence) => ({
      id: `event-${sequence}`,
      sequence,
      create_at: 1,
      type: 'step',
      name: 'text',
      data: {}
    }))
  )
  for (const index of [2, 0])
    client.emit('notification', {
      method: 'deepchat.host.event',
      params: { watchId: 'watch', event: history[index] }
    })
  await reader.waitIdle()
  expect(consumed).toEqual(['event-1', 'event-2', 'event-3'])
  expect(reader.cursor).toBe('3')
  expect(errors).toEqual([])
  await reader.close()
})

it('catches up across byte-bounded partial history pages triggered by compact host notices', async () => {
  const history: DimEvent[] = [1, 2, 3, 4, 5].map((sequence) => ({
    id: `event-${sequence}`,
    sequence,
    create_at: sequence,
    type: 'step',
    name: 'text',
    data: { delta: `chunk-${sequence}` }
  }))
  const calls: Array<{ after: string; through?: string; limit: number }> = []
  class Client extends EventEmitter {
    async call<T>(method: string, params: JsonValue = {}): Promise<T> {
      if (method === 'deepchat.host.subscribe') return { watchId: 'watch' } as T
      if (method === 'deepchat.storage.history') {
        const request = params as { after: string; through?: string; limit: number }
        calls.push(request)
        // Simulate native byte-budget paging returning fewer events than requested `limit`.
        const head = history.at(-1)?.sequence ?? 0
        const cutoff = request.through ?? head
        const remaining = history.filter(
          (event) =>
            BigInt(event.sequence) > BigInt(request.after) &&
            BigInt(event.sequence) <= BigInt(cutoff)
        )
        return {
          through: cutoff,
          events: remaining.slice(0, 2)
        } as T
      }
      return {} as T
    }
  }
  const client = new Client()
  const consumed: string[] = []
  const errors: unknown[] = []
  const reader = new DimSessionConnection(
    client,
    { sessionId: 'session', branchId: 'main' },
    (event) => {
      consumed.push(event.id)
    },
    (error) => errors.push(error)
  )
  await reader.start()
  expect(consumed).toEqual(['event-1', 'event-2', 'event-3', 'event-4', 'event-5'])
  expect(reader.cursor).toBe('5')
  expect(calls.map((call) => [call.after, call.through])).toEqual([
    ['0', undefined],
    ['2', '5'],
    ['4', '5']
  ])

  history.push({
    id: 'event-6',
    sequence: 6,
    create_at: 6,
    type: 'turn',
    name: 'end',
    data: { status: 'completed' }
  })
  client.emit('notification', {
    method: 'deepchat.host.event',
    params: {
      watchId: 'watch',
      event: { id: 'event-6', sequence: 6, create_at: 6, type: 'turn', name: 'end', data: {} }
    }
  })
  await reader.waitIdle()
  expect(consumed).toEqual(['event-1', 'event-2', 'event-3', 'event-4', 'event-5', 'event-6'])
  expect(reader.cursor).toBe('6')
  expect(errors).toEqual([])
  await reader.close()
})

it('surfaces the first terminal error through later idle waits instead of a generic stop', async () => {
  const original = new Error(
    'dim request deepchat.storage.history timed out; query its outcome before retrying'
  )
  let failHistory = false
  class Client extends EventEmitter {
    async call<T>(method: string, params: JsonValue = {}): Promise<T> {
      if (method === 'deepchat.host.subscribe') return { watchId: 'watch' } as T
      if (method === 'deepchat.storage.history') {
        if (failHistory) throw original
        return { through: 0, events: [] } as T
      }
      return {} as T
    }
  }
  const client = new Client()
  const errors: unknown[] = []
  const reader = new DimSessionConnection(
    client,
    { sessionId: 'session', branchId: 'main' },
    () => {},
    (error) => errors.push(error)
  )
  await reader.start()
  failHistory = true
  client.emit('notification', {
    method: 'deepchat.host.event',
    params: {
      watchId: 'watch',
      event: { id: 'event-1', sequence: 1, create_at: 1, type: 'step', name: 'text', data: {} }
    }
  })
  await expect.poll(() => errors.length, { timeout: 5_000, interval: 20 }).toBeGreaterThan(0)
  expect(errors).toEqual([original])
  await expect(reader.waitIdle()).rejects.toBe(original)
  await expect(reader.waitIdle()).rejects.toBe(original)
  await reader.close()
})

it('keeps the generic stop error when the reader was closed without a terminal failure', async () => {
  class Client extends EventEmitter {
    async call<T>(method: string): Promise<T> {
      if (method === 'deepchat.host.subscribe') return { watchId: 'watch' } as T
      if (method === 'deepchat.storage.history') return { through: 0, events: [] } as T
      return {} as T
    }
  }
  const client = new Client()
  const errors: unknown[] = []
  const reader = new DimSessionConnection(
    client,
    { sessionId: 'session', branchId: 'main' },
    () => {},
    (error) => errors.push(error)
  )
  await reader.start()
  await reader.close()
  await expect(reader.waitIdle()).rejects.toThrow(
    'dim reader stopped before completing its projection'
  )
  expect(errors).toEqual([])
})

it('reads native history directly and uses plugin history for legacy subscriptions', async () => {
  const history: DimEvent[] = []
  const methods: string[] = []
  class NativeClient extends EventEmitter {
    async call<T>(method: string, params: JsonValue = {}): Promise<T> {
      methods.push(method)
      if (method === 'deepchat.native_events.subscribe') return { watchId: 'native-watch' } as T
      if (method === 'deepchat.native_storage.history') {
        const { after } = params as { after: string }
        return {
          through: history.at(-1)?.sequence ?? 0,
          events: history.filter((event) => BigInt(event.sequence) > BigInt(after))
        } as T
      }
      return {} as T
    }
  }
  const nativeClient = new NativeClient()
  const consumed: string[] = []
  const nativeReader = new DimSessionConnection(
    nativeClient,
    { sessionId: 'session', branchId: 'main' },
    (event) => {
      consumed.push(event.id)
    },
    () => {}
  )
  await nativeReader.start()
  history.push({
    id: 'event-1',
    sequence: 1,
    create_at: 1,
    type: 'turn',
    name: 'end',
    data: {}
  })
  nativeClient.emit('notification', {
    method: 'deepchat.native_events.event',
    params: { watchId: 'native-watch', event: { ...history[0], data: {} } }
  })
  await nativeReader.waitIdle()
  await nativeReader.close()
  expect(consumed).toEqual(['event-1'])
  expect(methods).toContain('deepchat.native_events.subscribe')
  expect(methods).toContain('deepchat.native_events.unsubscribe')
  expect(methods).not.toContain('deepchat.host.subscribe')
  expect(methods).toContain('deepchat.native_storage.history')
  expect(methods).not.toContain('deepchat.storage.history')

  const fallbackMethods: string[] = []
  class LegacyClient extends EventEmitter {
    async call<T>(method: string): Promise<T> {
      fallbackMethods.push(method)
      if (method === 'deepchat.native_events.subscribe') {
        throw new DimMethodError(-32601, 'Unknown method', { appError: 'unknown_method' }, method)
      }
      if (method === 'deepchat.host.subscribe') return { watchId: 'legacy-watch' } as T
      if (method === 'deepchat.storage.history') return { through: 0, events: [] } as T
      return {} as T
    }
  }
  const legacyReader = new DimSessionConnection(
    new LegacyClient(),
    { sessionId: 'session', branchId: 'main' },
    () => {},
    () => {}
  )
  await legacyReader.start()
  await legacyReader.close()
  expect(fallbackMethods).toContain('deepchat.native_events.subscribe')
  expect(fallbackMethods).toContain('deepchat.host.subscribe')
  expect(fallbackMethods).toContain('deepchat.host.unsubscribe')
  expect(fallbackMethods).toContain('deepchat.storage.history')
  expect(fallbackMethods).not.toContain('deepchat.native_storage.history')
})

it('attaches for live session.model.progress notices and detaches on close', async () => {
  const calls: Array<{ method: string; params: JsonValue }> = []
  class ProgressClient extends EventEmitter {
    async call<T>(method: string, params: JsonValue = {}): Promise<T> {
      calls.push({ method, params })
      if (method === 'deepchat.native_events.subscribe') return { watchId: 'w-1' } as T
      if (method === 'deepchat.native_storage.history') return { through: 0, events: [] } as T
      if (method === 'session.attach' || method === 'session.detach') return {} as T
      return {} as T
    }
  }
  const client = new ProgressClient()
  const received: Array<{
    thinking: string
    text: string
    thinkingPartId?: string | null
    tools?: Array<{ callId: string; name: string; arguments: string }>
    retry?: {
      attempt: number
      maxAttempts: number
      retryAtMs: number
      reason?: string | null
    } | null
  }> = []
  const reader = new DimSessionConnection(
    client,
    { sessionId: 'dim-s1', branchId: 'main' },
    () => {},
    () => {},
    0,
    (progress) => {
      received.push({
        thinking: progress.thinking,
        text: progress.text,
        thinkingPartId: progress.thinkingPartId,
        tools: progress.tools,
        retry: progress.retry
      })
    }
  )
  await reader.start()
  client.emit('notification', {
    method: 'session.model.progress',
    params: {
      sessionId: 'dim-s1',
      branchId: 'main',
      turnId: 't1',
      requestId: 'r1',
      thinkingPartId: 'tp-1',
      thinkingStartedAt: 1000,
      thinking: 'Streaming thought...',
      thinkingOffset: 0,
      text: '',
      textOffset: 0,
      tools: [{ callId: 'call-1', name: 'exec', arguments: '{"command":"ls"}' }],
      retry: { attempt: 2, maxAttempts: 4, retryAtMs: 5000, kind: 'transient', reason: '503' }
    }
  })
  // Different branch/session must be ignored
  client.emit('notification', {
    method: 'session.model.progress',
    params: {
      sessionId: 'dim-other',
      branchId: 'main',
      turnId: 't2',
      requestId: 'r2',
      thinking: 'Other',
      thinkingOffset: 0,
      text: '',
      textOffset: 0
    }
  })
  await reader.close()
  expect(received).toEqual([
    {
      thinking: 'Streaming thought...',
      text: '',
      thinkingPartId: 'tp-1',
      tools: [{ callId: 'call-1', name: 'exec', arguments: '{"command":"ls"}' }],
      retry: { attempt: 2, maxAttempts: 4, retryAtMs: 5000, kind: 'transient', reason: '503' }
    }
  ])
  expect(calls.map((c) => c.method)).toContain('session.attach')
  expect(calls.map((c) => c.method)).toContain('session.detach')
})
