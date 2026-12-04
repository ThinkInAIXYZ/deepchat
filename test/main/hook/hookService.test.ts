import { EventEmitter } from 'node:events'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  HookCommandItem,
  HookEventName,
  HookEventPayload,
  HooksNotificationsSettings
} from '../../../src/shared/hooksNotifications'

const { spawnMock } = vi.hoisted(() => ({ spawnMock: vi.fn() }))

vi.mock('child_process', () => ({ spawn: spawnMock }))

import { HookService } from '../../../src/main/hook'
import { normalizeHooksNotificationsConfig } from '../../../src/main/hook/config'
import type { HookEvent } from '../../../src/main/hook/events'

describe('HookService helpers', () => {
  it('normalizeHooksNotificationsConfig sanitizes hook entries', () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const normalized = normalizeHooksNotificationsConfig({
      hooks: [
        {
          id: 'hook-1',
          name: ' Build Hook ',
          enabled: true,
          command: 'echo ok',
          events: ['SessionStart', 'UnknownEvent', 'SessionStart']
        },
        {
          enabled: false,
          command: 123
        }
      ],
      extra: 'ignored'
    })

    expect(normalized.hooks).toHaveLength(2)
    expect(normalized.hooks[0]).toEqual({
      id: 'hook-1',
      name: 'Build Hook',
      enabled: true,
      command: 'echo ok',
      events: ['SessionStart']
    })
    expect(normalized.hooks[1]).toEqual(
      expect.objectContaining({
        name: 'Hook 2',
        enabled: false,
        command: '',
        events: []
      })
    )
    expect(normalized.hooks[1].id).toBeTruthy()
    expect(warn).toHaveBeenCalledWith(expect.stringContaining('extra'))
  })

  it('normalizeHooksNotificationsConfig keeps valid hooks when one item is malformed', () => {
    const normalized = normalizeHooksNotificationsConfig({
      hooks: [
        {
          id: 'hook-1',
          name: 'First Hook',
          enabled: true,
          command: 'echo first',
          events: ['SessionStart']
        },
        'not-an-object',
        {
          name: 'Broken Hook',
          events: 'SessionStart'
        },
        {
          enabled: false,
          command: 'echo second'
        }
      ]
    })

    expect(normalized.hooks).toHaveLength(2)
    expect(normalized.hooks[0]).toEqual({
      id: 'hook-1',
      name: 'First Hook',
      enabled: true,
      command: 'echo first',
      events: ['SessionStart']
    })
    expect(normalized.hooks[1]).toEqual(
      expect.objectContaining({
        name: 'Hook 2',
        enabled: false,
        command: 'echo second',
        events: []
      })
    )
    expect(normalized.hooks[1].id).toBeTruthy()
  })
})

const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0))

const enabledHook = (id: string, events: HookEventName[]): HookCommandItem => ({
  id,
  name: id,
  enabled: true,
  command: `run-${id}`,
  events
})

class FakeChild extends EventEmitter {
  readonly stdout = new EventEmitter()
  readonly stderr = new EventEmitter()
  readonly stdin = { write: vi.fn(), end: vi.fn() }
  readonly kill = vi.fn()
}

const spawnedPayloads = (): HookEventPayload[] =>
  spawnMock.mock.results.map(
    (result) =>
      JSON.parse(
        (result.value as FakeChild).stdin.write.mock.calls[0][0] as string
      ) as HookEventPayload
  )

const createHarness = (hooks: HookCommandItem[] = []) => {
  let stored: HooksNotificationsSettings = { hooks }
  const getHooksNotificationsConfig = vi.fn(() => stored)
  const setHooksNotificationsConfig = vi.fn((next: HooksNotificationsSettings) => {
    stored = next
    return next
  })
  const getSession = vi.fn().mockResolvedValue(null)
  const service = new HookService(
    { getHooksNotificationsConfig, setHooksNotificationsConfig },
    { getSession }
  )
  return {
    service,
    getSession,
    getHooksNotificationsConfig,
    setHooksNotificationsConfig,
    writeExternally: (next: HooksNotificationsSettings) => {
      stored = next
    }
  }
}

const toolEvent = (sessionId: string, callId: string): HookEvent => ({
  event: 'PostToolUse',
  session: { sessionId, providerId: 'openai', modelId: 'gpt-5', projectDir: null },
  tool: { callId, name: 'read_file', params: '{"path":"a.txt"}', response: 'ok' }
})

beforeEach(() => {
  spawnMock.mockReset()
  spawnMock.mockImplementation(() => {
    const child = new FakeChild()
    queueMicrotask(() => child.emit('close', 0))
    return child
  })
})

afterEach(() => {
  vi.restoreAllMocks()
})

describe('HookService subscription index', () => {
  it('drops a queued event for a hook disabled or edited before delivery', async () => {
    const { service, getSession } = createHarness([
      enabledHook('a', ['PostToolUse']),
      enabledHook('b', ['PostToolUse']),
      enabledHook('c', ['PostToolUse'])
    ])
    let releaseSession: (value: null) => void = () => undefined
    getSession.mockReturnValueOnce(
      new Promise<null>((resolve) => {
        releaseSession = resolve
      })
    )

    service.notify({
      event: 'PostToolUse',
      session: { sessionId: 'session-1' },
      tool: { callId: 'call-1' }
    })
    await flush()
    service.updateConfig({
      hooks: [
        { ...enabledHook('a', ['PostToolUse']), enabled: false },
        { ...enabledHook('b', ['PostToolUse']), command: 'run-b-edited' },
        enabledHook('c', ['PostToolUse'])
      ]
    })
    releaseSession(null)
    await flush()

    expect(spawnMock.mock.calls.map(([command]) => command)).toEqual(['run-c'])
  })

  it('rebuilds the index when the service restarts around a maintenance window', async () => {
    const { service, writeExternally } = createHarness()

    await service.stop()
    expect(service.isObserved('Stop')).toBe(false)

    writeExternally({ hooks: [enabledHook('a', ['Stop'])] })
    service.start()

    expect(service.isObserved('Stop')).toBe(true)
  })
})

describe('HookService delivery ordering', () => {
  it('keeps one session in emission order even when enrichment is slow', async () => {
    const { service, getSession } = createHarness([enabledHook('a', ['PostToolUse'])])
    let releaseSession: (value: null) => void = () => undefined
    getSession.mockReturnValueOnce(
      new Promise<null>((resolve) => {
        releaseSession = resolve
      })
    )

    service.notify({
      event: 'PostToolUse',
      session: { sessionId: 'session-1' },
      tool: { callId: 'slow' }
    })
    service.notify(toolEvent('session-1', 'fast'))
    await flush()

    expect(spawnMock).not.toHaveBeenCalled()

    releaseSession(null)
    await flush()

    expect(spawnedPayloads().map((payload) => payload.tool?.callId)).toEqual(['slow', 'fast'])
  })

  it('does not let one session block another', async () => {
    const { service, getSession } = createHarness([enabledHook('a', ['PostToolUse'])])
    getSession.mockReturnValueOnce(new Promise<null>(() => undefined))

    service.notify({
      event: 'PostToolUse',
      session: { sessionId: 'blocked' },
      tool: { callId: 'stuck' }
    })
    service.notify(toolEvent('other', 'free'))
    await flush()

    expect(spawnedPayloads().map((payload) => payload.tool?.callId)).toEqual(['free'])
  })

  it('keeps delivering after a hook command fails to spawn', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const spawnError = new Error('spawn failed')
    const { service } = createHarness([
      enabledHook('broken', ['PostToolUse']),
      enabledHook('healthy', ['PostToolUse'])
    ])
    spawnMock.mockImplementationOnce(() => {
      throw spawnError
    })

    service.notify(toolEvent('session-1', 'first'))
    await flush()
    service.notify(toolEvent('session-1', 'second'))
    await flush()

    expect(spawnMock).toHaveBeenCalledTimes(4)
    expect(warn).toHaveBeenCalledWith('[HooksNotifications] Hook "broken" failed:', spawnError)
  })

  it('bounds captured command output while the command streams', async () => {
    const { service } = createHarness([enabledHook('a', ['SessionStart'])])
    const child = new FakeChild()
    spawnMock.mockImplementationOnce(() => child)

    const pending = service.testHookCommand('a')
    await flush()
    for (let index = 0; index < 64; index += 1) {
      child.stdout.emit('data', 'x'.repeat(4096))
    }
    child.emit('close', 0)

    const result = await pending
    expect(result.stdout).toHaveLength(2000)
    expect(result.stdout?.endsWith(' ...(truncated)')).toBe(true)
  })

  it('redacts diagnostics on every settlement path', async () => {
    const { service } = createHarness([enabledHook('a', ['SessionStart'])])
    const child = new FakeChild()
    spawnMock.mockImplementationOnce(() => child)

    const pending = service.testHookCommand('a')
    await flush()
    child.stderr.emit('data', 'Authorization: Bearer sk-secret-token\n')
    child.emit('error', new Error('spawn ENOENT'))

    const result = await pending
    expect(result.error).toBe('spawn ENOENT')
    expect(result.stderr).toBe('Authorization: ***REDACTED***\n')
  })
})

describe('HookService payload projection', () => {
  it('clones only the permission record and detaches it from later mutation', async () => {
    const { service } = createHarness([enabledHook('a', ['PermissionRequest'])])
    const clone = vi.spyOn(globalThis, 'structuredClone')
    const permission = { permissionType: 'write', metadata: { path: 'before.txt' } }

    service.notify({
      event: 'PermissionRequest',
      session: { sessionId: 'session-1', providerId: 'openai', modelId: 'gpt-5', projectDir: null },
      tool: { callId: 'call-1', name: 'write_file' },
      permission
    })
    permission.metadata.path = 'after.txt'
    await flush()

    expect(clone).toHaveBeenCalledTimes(1)
    expect(spawnedPayloads()[0].permission).toEqual({
      permissionType: 'write',
      metadata: { path: 'before.txt' }
    })
  })
})

describe('HookService detachment', () => {
  it('detaches session facts mutated after the event was accepted', async () => {
    const { service, getSession } = createHarness([enabledHook('a', ['Stop'])])
    let releaseSession: (value: null) => void = () => undefined
    getSession.mockReturnValueOnce(
      new Promise<null>((resolve) => {
        releaseSession = resolve
      })
    )
    const session = { sessionId: 'session-1', modelId: 'gpt-5' }

    service.notify({ event: 'Stop', session, stop: { reason: 'complete', userStop: false } })
    session.modelId = 'mutated'
    releaseSession(null)
    await flush()

    expect(spawnedPayloads()[0].session.modelId).toBe('gpt-5')
  })
})
