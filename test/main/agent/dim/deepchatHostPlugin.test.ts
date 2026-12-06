import { describe, expect, it, vi } from 'vitest'

vi.mock('@arcships/rutis', () => ({
  definePlugin: (plugin: unknown) => plugin
}))

import deepchatHostPlugin, {
  DESKTOP_EVENT_KEYS,
  desktopEventNotice
} from '../../../../plugins/dim/deepchat-host/index.mjs'

function matchesKeyFilter(patterns: string[], key: string): boolean {
  return patterns.some((pattern) =>
    pattern.endsWith('*') ? key.startsWith(pattern.slice(0, -1)) : pattern === key
  )
}

describe('deepchat-host desktop event bridge', () => {
  it('excludes context/prepare and model/call from dispatcher subscriptions while covering desktop-projected keys', () => {
    expect(matchesKeyFilter(DESKTOP_EVENT_KEYS, 'context/prepare')).toBe(false)
    expect(matchesKeyFilter(DESKTOP_EVENT_KEYS, 'model/call')).toBe(false)

    for (const key of [
      'input/message',
      'input/applied',
      'input/consumed',
      'approval/request',
      'turn/start',
      'turn/end',
      'context/configured',
      'context/compaction',
      'model/usage',
      'step/text',
      'step/tool-call',
      'step/tool-result',
      'deepchat/input-representation',
      'deepchat/history-sealed'
    ]) {
      expect(matchesKeyFilter(DESKTOP_EVENT_KEYS, key), key).toBe(true)
    }
  })

  it('strips event payloads in desktop notifications while preserving metadata and BigInt sequences', async () => {
    const notice = desktopEventNotice({
      id: 'event-2193',
      sequence: 2193n,
      create_at: 1700000000000,
      type: 'step',
      name: 'tool-result',
      data: { results: [{ content: 'x'.repeat(2 * 1024 * 1024) }] }
    })

    expect(notice).toEqual({
      id: 'event-2193',
      sequence: 2193n,
      create_at: 1700000000000,
      type: 'step',
      name: 'tool-result',
      data: {}
    })

    let registeredObserver: {
      apply: (branch: { use: (name: string) => unknown }) => Promise<void>
    } | null = null
    let managementHandler:
      | ((call: {
          method: string
          params: Record<string, unknown>
          callId: string
          origin: { connectionId: string }
        }) => Promise<{ kind?: string; value?: Record<string, unknown> }>)
      | null = null
    const notifications: Array<Record<string, unknown>> = []

    const services: Record<string, unknown> = {
      sessions: {
        history: vi.fn(async () => ({ ok: true, value: { through: 0, events: [] } }))
      },
      callChannel: {
        notify: vi.fn(async (payload: Record<string, unknown>) => {
          notifications.push(payload)
        }),
        closed: vi.fn(() => new Promise(() => undefined))
      },
      partRegistry: {
        registerDefinition: vi.fn(
          async (_scope: string, name: string, definition: typeof registeredObserver) => {
            if (name === 'DeepChatDesktopEvents') registeredObserver = definition
          }
        )
      },
      managementMethods: {
        register: vi.fn(
          async (
            namespace: string,
            _decls: unknown[],
            handler: NonNullable<typeof managementHandler>
          ) => {
            if (namespace === 'deepchat.host') managementHandler = handler
          }
        )
      }
    }

    await (
      deepchatHostPlugin as {
        apply: (
          ctx: { use: (name: string) => unknown; effect: (fn: () => void) => void },
          config: Record<string, unknown>
        ) => Promise<void>
      }
    ).apply(
      {
        use: (name: string) => services[name],
        effect: vi.fn()
      },
      { hostAddress: 'unused', profile: 'mock' }
    )

    expect(registeredObserver).toBeTruthy()
    expect(managementHandler).toBeTruthy()

    const subscribed = await managementHandler!({
      method: 'deepchat.host.subscribe',
      params: { sessionId: 'sess-1', branchId: 'main' },
      callId: 'call-1',
      origin: { connectionId: 'conn-1' }
    })
    const watchId = subscribed.value?.watchId as string
    expect(watchId).toBeTruthy()

    let listenKeys: string[] = []
    let listener: ((event: Record<string, unknown>) => void) | null = null
    await registeredObserver!.apply({
      use: (name: string) => {
        if (name === 'timelineIdentity') {
          return { get: async () => ({ sessionId: 'sess-1', branchId: 'main' }) }
        }
        if (name === 'dispatcher') {
          return {
            listen: async (_name: string, keys: string[], cb: NonNullable<typeof listener>) => {
              listenKeys = keys
              listener = cb
            }
          }
        }
        return undefined
      }
    })

    expect(listenKeys).toEqual(DESKTOP_EVENT_KEYS)
    listener!({
      id: 'evt-large',
      sequence: 42,
      create_at: 12345,
      type: 'turn',
      name: 'end',
      data: { huge: 'y'.repeat(1024 * 1024) }
    })
    await Promise.resolve()

    expect(notifications).toEqual([
      {
        connectionId: 'conn-1',
        callId: 'call-1',
        method: 'deepchat.host.event',
        params: {
          watchId,
          sessionId: 'sess-1',
          branchId: 'main',
          event: {
            id: 'evt-large',
            sequence: 42,
            create_at: 12345,
            type: 'turn',
            name: 'end',
            data: {}
          }
        }
      }
    ])
  })

  it('skips registering the JS branch observer when native desktop events are enabled', async () => {
    let managementHandler:
      | ((call: {
          method: string
          params: Record<string, unknown>
          callId: string
          origin: { connectionId: string }
        }) => Promise<{ code?: string; message?: string }>)
      | null = null
    const registerDefinition = vi.fn(async () => undefined)
    const services: Record<string, unknown> = {
      sessions: {},
      callChannel: {
        notify: vi.fn(),
        closed: vi.fn(() => new Promise(() => undefined))
      },
      partRegistry: { registerDefinition },
      managementMethods: {
        register: vi.fn(
          async (
            namespace: string,
            _decls: unknown[],
            handler: NonNullable<typeof managementHandler>
          ) => {
            if (namespace === 'deepchat.host') managementHandler = handler
          }
        )
      }
    }

    await (
      deepchatHostPlugin as {
        apply: (
          ctx: { use: (name: string) => unknown; effect: (fn: () => void) => void },
          config: Record<string, unknown>
        ) => Promise<void>
      }
    ).apply(
      {
        use: (name: string) => services[name],
        effect: vi.fn()
      },
      { hostAddress: 'unused', profile: 'product', nativeEvents: true }
    )

    expect(registerDefinition).not.toHaveBeenCalledWith(
      'branch',
      'DeepChatDesktopEvents',
      expect.anything()
    )
    expect(
      await managementHandler!({
        method: 'deepchat.host.subscribe',
        params: { sessionId: 'sess-1', branchId: 'main' },
        callId: 'call-1',
        origin: { connectionId: 'conn-1' }
      })
    ).toMatchObject({ code: 'unsupported' })
  })
})
