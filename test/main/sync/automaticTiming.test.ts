import { afterEach, describe, expect, it, vi } from 'vitest'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { gzipSync } from 'node:zlib'
import { createHash } from 'node:crypto'
import { AutomaticSync } from '@/sync/replica/automatic'
import type { SyncReplicaStore } from '@/sync/replica/store'

vi.unmock('fs')
vi.unmock('node:fs')

const preferenceReadControl = vi.hoisted(() => ({
  gate: null as Promise<void> | null,
  error: null as NodeJS.ErrnoException | null,
  started: 0
}))

vi.mock('node:fs/promises', async (importOriginal) => {
  const actual = await importOriginal<typeof import('node:fs/promises')>()
  return {
    ...actual,
    readFile: async (...args: Parameters<typeof actual.readFile>) => {
      if (String(args[0]).endsWith('automatic.json') && preferenceReadControl.gate) {
        preferenceReadControl.started += 1
        await preferenceReadControl.gate
        if (preferenceReadControl.error) throw preferenceReadControl.error
      }
      return actual.readFile(...args)
    }
  }
})

function createTrackingAutomatic(directory: string, requestedPaths: string[]): AutomaticSync {
  const store = {
    replicaId: 'peer',
    subscribe: () => () => {},
    cursor: () => 0,
    lastStart: () => 0
  } as unknown as SyncReplicaStore
  return new AutomaticSync({
    directory,
    store,
    available: () => true,
    changed: () => {},
    connection: async () => ({
      hostUrl: 'https://sync.example.test',
      hostId: 'host',
      token: 'token'
    }),
    fetch: async (input) => {
      const url = String(input)
      requestedPaths.push(new URL(url).pathname)
      if (url.endsWith('/status'))
        return Response.json({
          protocol: 2,
          hostId: 'host',
          replicaId: 'host',
          revision: 0,
          writable: true
        })
      return new Response('offline', { status: 503 })
    }
  })
}

describe('Automatic sync timing contract', () => {
  let automatic: AutomaticSync | undefined
  let directory: string
  afterEach(async () => {
    await automatic?.close()
    preferenceReadControl.gate = null
    preferenceReadControl.error = null
    preferenceReadControl.started = 0
    vi.useRealTimers()
    if (directory) await rm(directory, { recursive: true, force: true })
  })

  it('debounces bursts, limits starts, caps continuous edits and leaves idle data alone', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-timing-'))
    vi.useFakeTimers({
      toFake: ['Date', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval']
    })
    vi.setSystemTime(new Date('2026-09-22T00:00:00Z'))
    let changed = () => {}
    let lastStart = 0
    const starts: number[] = []
    const store = {
      replicaId: 'peer',
      subscribe: (listener: () => void) => {
        changed = listener
        return () => {}
      },
      lastStart: () => lastStart,
      started: (at: number) => {
        lastStart = at
        starts.push(at)
      },
      cursor: () => 0,
      revision: () => 0,
      exportWithStatus: () => ({
        batch: { protocol: 2, replicaId: 'peer', after: 0, through: 0, units: [] },
        blocked: false
      }),
      apply: async () => true
    } as unknown as SyncReplicaStore
    const data = gzipSync(
      JSON.stringify({ protocol: 2, replicaId: 'host', after: 0, through: 0, units: [] })
    )
    const manifest = {
      id: createHash('sha256').update(data).digest('hex'),
      size: data.length,
      parts: 1,
      through: 0,
      replicaId: 'host'
    }
    automatic = new AutomaticSync({
      directory,
      store,
      available: () => true,
      changed: () => {},
      connection: async () => ({
        hostUrl: 'https://sync.example.test',
        hostId: 'host',
        token: 'token'
      }),
      fetch: async (url, options) => {
        const route = new URL(String(url)).pathname
        if (route.endsWith('/events'))
          return new Response(
            new ReadableStream({
              start(controller) {
                const heartbeat = setInterval(
                  () => controller.enqueue(new TextEncoder().encode(': heartbeat\n\n')),
                  25_000
                )
                options?.signal?.addEventListener(
                  'abort',
                  () => {
                    clearInterval(heartbeat)
                    controller.close()
                  },
                  { once: true }
                )
              }
            }),
            { headers: { 'content-type': 'text/event-stream' } }
          )
        if (route.endsWith('/part')) return new Response(data)
        return Response.json(
          route.endsWith('/status')
            ? { protocol: 2, hostId: 'host', replicaId: 'host', revision: 0, writable: true }
            : route.endsWith('/cursor')
              ? { cursor: 0 }
              : manifest
        )
      }
    })
    await automatic.setEnabled(true)
    await vi.waitFor(() => expect(automatic!.status().phase).toBe('idle'))
    await vi.advanceTimersByTimeAsync(60_000)
    const before = starts.length
    changed()
    await vi.advanceTimersByTimeAsync(10_000)
    changed()
    await vi.advanceTimersByTimeAsync(14_999)
    expect(starts).toHaveLength(before)
    await vi.advanceTimersByTimeAsync(1)
    await vi.waitFor(() => expect(automatic!.status().phase).toBe('idle'))
    expect(starts).toHaveLength(before + 1)
    const burstStart = lastStart
    changed()
    await vi.advanceTimersByTimeAsync(burstStart + 59_999 - Date.now())
    expect(starts).toHaveLength(before + 1)
    await vi.advanceTimersByTimeAsync(1)
    await vi.waitFor(() => expect(automatic!.status().phase).toBe('idle'))
    expect(lastStart - burstStart).toBe(60_000)
    const firstChange = Date.now()
    changed()
    for (let tick = 0; tick < 11; tick++) {
      await vi.advanceTimersByTimeAsync(10_000)
      changed()
    }
    const continuousBefore = starts.length
    await vi.advanceTimersByTimeAsync(firstChange + 119_999 - Date.now())
    expect(starts).toHaveLength(continuousBefore)
    await vi.advanceTimersByTimeAsync(1)
    await vi.waitFor(() => expect(automatic!.status().phase).toBe('idle'))
    expect(lastStart - firstChange).toBe(120_000)
    const settled = starts.length
    await vi.advanceTimersByTimeAsync(10 * 60_000)
    expect(starts).toHaveLength(settled)
  })

  it('loads saved preferences separately from starting the connection', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-startup-'))
    await writeFile(
      join(directory, 'automatic.json'),
      JSON.stringify({ enabled: true, lastSuccessAt: 123 })
    )
    const requestedPaths: string[] = []
    const store = {
      replicaId: 'peer',
      subscribe: () => () => {},
      cursor: () => 0,
      lastStart: () => 0
    } as unknown as SyncReplicaStore
    automatic = new AutomaticSync({
      directory,
      store,
      available: () => true,
      changed: () => {},
      connection: async () => ({
        hostUrl: 'https://sync.example.test',
        hostId: 'host',
        token: 'token'
      }),
      fetch: async (input) => {
        const url = String(input)
        requestedPaths.push(new URL(url).pathname)
        if (url.endsWith('/status'))
          return Response.json({
            protocol: 2,
            hostId: 'host',
            replicaId: 'host',
            revision: 0,
            writable: true
          })
        return new Response('offline', { status: 503 })
      }
    })

    await automatic.loadPreferences()
    expect(automatic.status()).toMatchObject({
      enabled: true,
      phase: 'waiting',
      lastSuccessAt: 123
    })
    expect(requestedPaths).toHaveLength(0)

    await automatic.start()
    await vi.waitFor(() =>
      expect(requestedPaths).toEqual(
        expect.arrayContaining([
          expect.stringMatching(/\/status$/),
          expect.stringMatching(/\/events$/)
        ])
      )
    )
  })

  it('retries an unresolved preference load on start without rereading resolved ones', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-reload-'))
    await writeFile(join(directory, 'automatic.json'), '{broken')
    const requestedPaths: string[] = []
    automatic = createTrackingAutomatic(directory, requestedPaths)

    await automatic.loadPreferences()
    expect(automatic.status()).toMatchObject({ enabled: false, phase: 'failed' })

    await writeFile(
      join(directory, 'automatic.json'),
      JSON.stringify({ enabled: true, lastSuccessAt: 123 })
    )
    await automatic.start()
    expect(automatic.status()).toMatchObject({ enabled: true, lastSuccessAt: 123 })
    await vi.waitFor(() => expect(requestedPaths).toContain('/sync/v2/events'))

    await automatic.pause()
    await writeFile(join(directory, 'automatic.json'), '{broken-again')
    await automatic.start()
    expect(automatic.status()).toMatchObject({ enabled: true, lastSuccessAt: 123 })
    expect(automatic.status().error).not.toBe('sync.tunnel.error.storageFailed')
  })

  it('clears storageFailed and notifies changed when preferences recover disabled', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-reload-off-'))
    await writeFile(join(directory, 'automatic.json'), '{broken')
    const store = {
      replicaId: 'peer',
      subscribe: () => () => {},
      cursor: () => 0,
      lastStart: () => 0
    } as unknown as SyncReplicaStore
    const changed = vi.fn()
    automatic = new AutomaticSync({
      directory,
      store,
      available: () => true,
      changed,
      connection: async () => null
    })

    await automatic.loadPreferences()
    expect(automatic.status()).toMatchObject({
      enabled: false,
      phase: 'failed',
      error: 'sync.tunnel.error.storageFailed'
    })
    changed.mockClear()

    await writeFile(
      join(directory, 'automatic.json'),
      JSON.stringify({ enabled: false, lastSuccessAt: null })
    )
    await automatic.start()
    expect(automatic.status()).toMatchObject({ enabled: false, phase: 'off', error: null })
    expect(changed).toHaveBeenCalledTimes(1)
  })

  it('does not let an in-flight preference load override newer setEnabled or pause', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-race-'))
    await writeFile(
      join(directory, 'automatic.json'),
      JSON.stringify({ enabled: true, lastSuccessAt: null })
    )
    const requestedPaths: string[] = []
    automatic = createTrackingAutomatic(directory, requestedPaths)

    let releaseGate!: () => void
    preferenceReadControl.gate = new Promise<void>((resolve) => {
      releaseGate = resolve
    })
    const starting = automatic.start()
    await vi.waitFor(() => expect(preferenceReadControl.started).toBe(1))

    await automatic.setEnabled(false)
    releaseGate()
    await starting
    expect(automatic.status().enabled).toBe(false)
    expect(requestedPaths).toHaveLength(0)

    await automatic.close()
    await writeFile(
      join(directory, 'automatic.json'),
      JSON.stringify({ enabled: true, lastSuccessAt: null })
    )
    const pausedPaths: string[] = []
    automatic = createTrackingAutomatic(directory, pausedPaths)
    preferenceReadControl.gate = new Promise<void>((resolve) => {
      releaseGate = resolve
    })

    const pendingStart = automatic.start()
    await vi.waitFor(() => expect(preferenceReadControl.started).toBe(2))
    await automatic.pause()
    releaseGate()
    await pendingStart
    expect(automatic.status().enabled).toBe(true)
    expect(pausedPaths).toHaveLength(0)
  })

  it('does not let a failed in-flight preference read override newer setEnabled', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-race-error-'))
    const requestedPaths: string[] = []
    automatic = createTrackingAutomatic(directory, requestedPaths)

    let releaseGate!: () => void
    preferenceReadControl.gate = new Promise<void>((resolve) => {
      releaseGate = resolve
    })
    preferenceReadControl.error = Object.assign(new Error('I/O error'), { code: 'EIO' })

    const starting = automatic.start()
    await vi.waitFor(() => expect(preferenceReadControl.started).toBe(1))

    await automatic.setEnabled(false)
    releaseGate()
    await starting

    expect(automatic.status()).toMatchObject({ enabled: false, phase: 'off', error: null })
    expect(requestedPaths).toHaveLength(0)
  })

  it('keeps saved preference visible without subscription transfers until start()', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-subscription-gate-'))
    await writeFile(
      join(directory, 'automatic.json'),
      JSON.stringify({ enabled: true, lastSuccessAt: null })
    )
    vi.useFakeTimers({
      toFake: ['Date', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval']
    })
    vi.setSystemTime(new Date('2026-09-22T00:00:00Z'))
    let notifyChange = () => {}
    const starts: number[] = []
    const requestedPaths: string[] = []
    let lastStart = 0
    const store = {
      replicaId: 'peer',
      subscribe: (listener: () => void) => {
        notifyChange = listener
        return () => {}
      },
      lastStart: () => lastStart,
      started: (at: number) => {
        lastStart = at
        starts.push(at)
      },
      cursor: () => 0,
      revision: () => 0,
      exportWithStatus: () => ({
        batch: { protocol: 2, replicaId: 'peer', after: 0, through: 0, units: [] },
        blocked: false
      }),
      apply: async () => true
    } as unknown as SyncReplicaStore
    const data = gzipSync(
      JSON.stringify({ protocol: 2, replicaId: 'host', after: 0, through: 0, units: [] })
    )
    const manifest = {
      id: createHash('sha256').update(data).digest('hex'),
      size: data.length,
      parts: 1,
      through: 0,
      replicaId: 'host'
    }
    automatic = new AutomaticSync({
      directory,
      store,
      available: () => true,
      changed: () => {},
      connection: async () => ({
        hostUrl: 'https://sync.example.test',
        hostId: 'host',
        token: 'token'
      }),
      fetch: async (url, options) => {
        const route = new URL(String(url)).pathname
        requestedPaths.push(route)
        if (route.endsWith('/events'))
          return new Response(
            new ReadableStream({
              start(controller) {
                const heartbeat = setInterval(
                  () => controller.enqueue(new TextEncoder().encode(': heartbeat\n\n')),
                  25_000
                )
                options?.signal?.addEventListener(
                  'abort',
                  () => {
                    clearInterval(heartbeat)
                    controller.close()
                  },
                  { once: true }
                )
              }
            }),
            { headers: { 'content-type': 'text/event-stream' } }
          )
        if (route.endsWith('/part')) return new Response(data)
        return Response.json(
          route.endsWith('/status')
            ? { protocol: 2, hostId: 'host', replicaId: 'host', revision: 0, writable: true }
            : route.endsWith('/cursor')
              ? { cursor: 0 }
              : manifest
        )
      }
    })

    await automatic.loadPreferences()
    expect(automatic.status()).toMatchObject({ enabled: true, phase: 'waiting' })

    notifyChange()
    await vi.advanceTimersByTimeAsync(10 * 60_000)
    expect(automatic.status().enabled).toBe(true)
    expect(starts).toHaveLength(0)
    expect(requestedPaths).toHaveLength(0)

    automatic.start()
    await vi.advanceTimersByTimeAsync(10_000)
    notifyChange()
    await vi.advanceTimersByTimeAsync(120_000)
    expect(starts.length).toBeGreaterThan(0)
  })

  it('does not retry or overwrite status when pause aborts an in-flight exchange', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-pause-exchange-'))
    vi.useFakeTimers({
      toFake: ['Date', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval']
    })
    vi.setSystemTime(new Date('2026-09-22T00:00:00Z'))
    let available = true
    let downloadCalled = false
    const requestedPaths: string[] = []
    let lastStart = 0
    const store = {
      replicaId: 'peer',
      subscribe: () => () => {},
      lastStart: () => lastStart,
      started: (at: number) => {
        lastStart = at
      },
      cursor: () => 0,
      revision: () => 0,
      exportWithStatus: () => ({
        batch: { protocol: 2, replicaId: 'peer', after: 0, through: 0, units: [] },
        blocked: false
      }),
      apply: async () => true
    } as unknown as SyncReplicaStore
    automatic = new AutomaticSync({
      directory,
      store,
      available: () => available,
      changed: () => {},
      connection: async () => ({
        hostUrl: 'https://sync.example.test',
        hostId: 'host',
        token: 'token'
      }),
      fetch: async (url, options) => {
        const route = new URL(String(url)).pathname
        requestedPaths.push(route)
        if (route.endsWith('/events'))
          return new Response(
            new ReadableStream({
              start(controller) {
                options?.signal?.addEventListener('abort', () => controller.close(), { once: true })
              }
            }),
            { headers: { 'content-type': 'text/event-stream' } }
          )
        if (route.endsWith('/status'))
          return Response.json({
            protocol: 2,
            hostId: 'host',
            replicaId: 'host',
            revision: 0,
            writable: true
          })
        if (route.endsWith('/cursor')) return Response.json({ cursor: 0 })
        if (route.endsWith('/download')) {
          downloadCalled = true
          return new Promise<Response>((_resolve, reject) => {
            options?.signal?.addEventListener('abort', () => reject(new Error('aborted')), {
              once: true
            })
          })
        }
        return Response.json({})
      }
    })

    await automatic.setEnabled(true)
    for (let tick = 0; tick < 100 && !downloadCalled; tick++) {
      await vi.advanceTimersByTimeAsync(100)
    }
    expect(downloadCalled).toBe(true)
    expect(automatic.status().phase).toBe('syncing')

    await automatic.pause()
    expect(automatic.status()).toMatchObject({ enabled: true, phase: 'syncing', error: null })

    available = false
    requestedPaths.length = 0
    automatic.request(true)
    await vi.advanceTimersByTimeAsync(180_000)

    expect(requestedPaths).toHaveLength(0)
    expect(automatic.status()).toMatchObject({ enabled: true, phase: 'syncing', error: null })
  })

  it('reconnects when start overlaps an unawaited pause of an active stream', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-pause-start-'))
    await writeFile(
      join(directory, 'automatic.json'),
      JSON.stringify({ enabled: true, lastSuccessAt: null })
    )
    const eventSignals: Array<AbortSignal | null | undefined> = []
    const store = {
      replicaId: 'peer',
      subscribe: () => () => {},
      cursor: () => 0,
      lastStart: () => 0
    } as unknown as SyncReplicaStore
    automatic = new AutomaticSync({
      directory,
      store,
      available: () => true,
      changed: () => {},
      connection: async () => ({
        hostUrl: 'https://sync.example.test',
        hostId: 'host',
        token: 'token'
      }),
      fetch: async (input, options) => {
        if (new URL(String(input)).pathname.endsWith('/status'))
          return Response.json({
            protocol: 2,
            hostId: 'host',
            replicaId: 'host',
            revision: 0,
            writable: true
          })
        eventSignals.push(options?.signal)
        return new Response(
          new ReadableStream({
            start(controller) {
              options?.signal?.addEventListener('abort', () => controller.close(), { once: true })
            }
          }),
          { headers: { 'content-type': 'text/event-stream' } }
        )
      }
    })

    await automatic.start()
    await vi.waitFor(() => expect(eventSignals).toHaveLength(1))

    const pausing = automatic.pause()
    const starting = automatic.start()
    await vi.waitFor(() => expect(eventSignals).toHaveLength(2))
    await Promise.all([pausing, starting])

    expect(eventSignals[0]?.aborted).toBe(true)
    expect(eventSignals[1]?.aborted).toBe(false)
  })

  it('leaves setEnabled startup to resume start() when maintenance pauses during preflight', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-enable-pause-'))
    vi.useFakeTimers({
      toFake: ['Date', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval']
    })
    let available = true
    let releaseStatus!: () => void
    const statusGate = new Promise<void>((resolve) => {
      releaseStatus = resolve
    })
    let markStatusStarted!: () => void
    const statusStarted = new Promise<void>((resolve) => {
      markStatusStarted = resolve
    })
    const requestedPaths: string[] = []
    const eventSignals: Array<AbortSignal | null | undefined> = []
    let statusCalls = 0
    const store = {
      replicaId: 'peer',
      subscribe: () => () => {},
      cursor: () => 0,
      lastStart: () => 0
    } as unknown as SyncReplicaStore
    automatic = new AutomaticSync({
      directory,
      store,
      available: () => available,
      changed: () => {},
      connection: async () => ({
        hostUrl: 'https://sync.example.test',
        hostId: 'host',
        token: 'token'
      }),
      fetch: async (input, options) => {
        const route = new URL(String(input)).pathname
        requestedPaths.push(route)
        if (route.endsWith('/status')) {
          statusCalls += 1
          if (statusCalls === 1) {
            markStatusStarted()
            await statusGate
          }
          return Response.json({
            protocol: 2,
            hostId: 'host',
            replicaId: 'host',
            revision: 0,
            writable: true
          })
        }
        if (route.endsWith('/events')) {
          eventSignals.push(options?.signal)
          return new Response(
            new ReadableStream({
              start(controller) {
                options?.signal?.addEventListener('abort', () => controller.close(), { once: true })
              }
            }),
            { headers: { 'content-type': 'text/event-stream' } }
          )
        }
        return Response.json({ cursor: 0 })
      }
    })

    const enabling = automatic.setEnabled(true)
    await statusStarted
    available = false
    await automatic.pause()
    releaseStatus()
    await enabling
    await vi.advanceTimersByTimeAsync(60_000)

    expect(automatic.status().enabled).toBe(true)
    expect(requestedPaths).toHaveLength(1)
    expect(eventSignals).toHaveLength(0)

    available = true
    await automatic.start()
    await vi.waitFor(() => expect(eventSignals).toHaveLength(1))
    expect(eventSignals[0]?.aborted).toBe(false)
  })

  it('connects setEnabled when maintenance resumes before preflight finishes', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-enable-resume-'))
    vi.useFakeTimers({
      toFake: ['Date', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval']
    })
    let available = true
    let releaseStatus!: () => void
    const statusGate = new Promise<void>((resolve) => {
      releaseStatus = resolve
    })
    let markStatusStarted!: () => void
    const statusStarted = new Promise<void>((resolve) => {
      markStatusStarted = resolve
    })
    const eventSignals: Array<AbortSignal | null | undefined> = []
    const starts: number[] = []
    let lastStart = 0
    let statusCalls = 0
    const data = gzipSync(
      JSON.stringify({ protocol: 2, replicaId: 'host', after: 0, through: 0, units: [] })
    )
    const manifest = {
      id: createHash('sha256').update(data).digest('hex'),
      size: data.length,
      parts: 1,
      through: 0,
      replicaId: 'host'
    }
    const store = {
      replicaId: 'peer',
      subscribe: () => () => {},
      cursor: () => 0,
      lastStart: () => lastStart,
      started: (at: number) => {
        lastStart = at
        starts.push(at)
      },
      revision: () => 0,
      exportWithStatus: () => ({
        batch: { protocol: 2, replicaId: 'peer', after: 0, through: 0, units: [] },
        blocked: false
      }),
      apply: async () => true
    } as unknown as SyncReplicaStore
    automatic = new AutomaticSync({
      directory,
      store,
      available: () => available,
      changed: () => {},
      connection: async () => ({
        hostUrl: 'https://sync.example.test',
        hostId: 'host',
        token: 'token'
      }),
      fetch: async (input, options) => {
        const route = new URL(String(input)).pathname
        if (route.endsWith('/status')) {
          statusCalls += 1
          if (statusCalls === 1) {
            markStatusStarted()
            await statusGate
          }
          return Response.json({
            protocol: 2,
            hostId: 'host',
            replicaId: 'host',
            revision: 0,
            writable: true
          })
        }
        if (route.endsWith('/events')) {
          eventSignals.push(options?.signal)
          return new Response(
            new ReadableStream({
              start(controller) {
                const heartbeat = setInterval(
                  () => controller.enqueue(new TextEncoder().encode(': heartbeat\n\n')),
                  25_000
                )
                options?.signal?.addEventListener(
                  'abort',
                  () => {
                    clearInterval(heartbeat)
                    controller.close()
                  },
                  { once: true }
                )
              }
            }),
            { headers: { 'content-type': 'text/event-stream' } }
          )
        }
        if (route.endsWith('/part')) return new Response(data)
        return Response.json(
          route.endsWith('/cursor') ? { cursor: 0 } : route.endsWith('/download') ? manifest : {}
        )
      }
    })

    const enabling = automatic.setEnabled(true)
    await statusStarted
    available = false
    await automatic.pause()
    available = true
    await automatic.start()
    releaseStatus()
    await enabling
    await vi.advanceTimersByTimeAsync(60_000)

    expect(automatic.status()).toMatchObject({ enabled: true, error: null })
    expect(starts).toHaveLength(1)
    expect(eventSignals).toHaveLength(1)
    expect(eventSignals[0]?.aborted).toBe(false)
  })

  it('does not report failure or schedule retry when start overlaps pause of an active exchange', async () => {
    directory = await mkdtemp(join(tmpdir(), 'deepchat-sync-pause-exchange-start-'))
    vi.useFakeTimers({
      toFake: ['Date', 'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval']
    })
    const phases: string[] = []
    const eventSignals: Array<AbortSignal | null | undefined> = []
    let downloadCalled = false
    const store = {
      replicaId: 'peer',
      subscribe: () => () => {},
      cursor: () => 0,
      lastStart: () => 0,
      started: () => {},
      revision: () => 0,
      exportWithStatus: () => ({
        batch: { protocol: 2, replicaId: 'peer', after: 0, through: 0, units: [] },
        blocked: false
      }),
      apply: async () => true
    } as unknown as SyncReplicaStore
    automatic = new AutomaticSync({
      directory,
      store,
      available: () => true,
      changed: () => {
        if (automatic) phases.push(automatic.status().phase)
      },
      connection: async () => ({
        hostUrl: 'https://sync.example.test',
        hostId: 'host',
        token: 'token'
      }),
      fetch: async (input, options) => {
        const route = new URL(String(input)).pathname
        if (route.endsWith('/events')) {
          eventSignals.push(options?.signal)
          return new Response(
            new ReadableStream({
              start(controller) {
                options?.signal?.addEventListener('abort', () => controller.close(), { once: true })
              }
            }),
            { headers: { 'content-type': 'text/event-stream' } }
          )
        }
        if (route.endsWith('/status'))
          return Response.json({
            protocol: 2,
            hostId: 'host',
            replicaId: 'host',
            revision: 0,
            writable: true
          })
        if (route.endsWith('/cursor')) return Response.json({ cursor: 0 })
        if (route.endsWith('/download')) {
          downloadCalled = true
          return new Promise<Response>((_resolve, reject) => {
            options?.signal?.addEventListener('abort', () => reject(new Error('aborted')), {
              once: true
            })
          })
        }
        return Response.json({})
      }
    })

    await automatic.setEnabled(true)
    for (let tick = 0; tick < 100 && !downloadCalled; tick++) {
      await vi.advanceTimersByTimeAsync(100)
    }
    expect(downloadCalled).toBe(true)
    phases.length = 0

    const pausing = automatic.pause()
    const starting = automatic.start()
    await Promise.all([pausing, starting])
    await vi.waitFor(() => expect(eventSignals).toHaveLength(2))

    expect(phases).not.toContain('failed')
    expect(automatic.status().error).toBeNull()
  })
})
