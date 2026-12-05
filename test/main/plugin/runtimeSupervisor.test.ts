import { describe, expect, it, vi } from 'vitest'

import {
  PluginRuntimeSupervisor,
  type PluginRuntimeFingerprint,
  type PluginRuntimeProcessPort,
  type PluginRuntimeSafetyStore
} from '@/plugin/runtimeSupervisor'

function deferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((promiseResolve, promiseReject) => {
    resolve = promiseResolve
    reject = promiseReject
  })
  return { promise, resolve, reject }
}

function createProcessPort() {
  const running = new Set<string>()
  const active = new Set<string>()
  const port: PluginRuntimeProcessPort = {
    isReady: vi.fn(() => true),
    isRunning: vi.fn((serverName) => running.has(serverName)),
    isActive: vi.fn((serverName) => active.has(serverName)),
    start: vi.fn(async (serverName) => {
      active.add(serverName)
      running.add(serverName)
    }),
    stop: vi.fn(async (serverName) => {
      running.delete(serverName)
      active.delete(serverName)
    })
  }
  return { port, running, active }
}

function createSafetyStore() {
  const values = new Map<string, unknown>()
  const store: PluginRuntimeSafetyStore = {
    read: vi.fn((key) => values.get(key)),
    write: vi.fn((key, sentinel) => values.set(key, sentinel)),
    remove: vi.fn((key) => values.delete(key))
  }
  return { store, values }
}

function runtimeFingerprint(seed: string): PluginRuntimeFingerprint {
  return {
    value: seed.repeat(64),
    pluginId: 'com.deepchat.plugins.fixture',
    runtimeId: 'fixture-runtime',
    target: 'linux/x64',
    binarySha256: seed.repeat(64)
  }
}

function register(
  supervisor: PluginRuntimeSupervisor,
  serverName: string,
  startMode: 'eager' | 'onDemand' = 'eager',
  adapter?: { start: () => Promise<void>; stop: () => Promise<void> },
  launchGuard?: { verify: () => Promise<PluginRuntimeFingerprint> }
) {
  supervisor.registerServer({
    pluginId: 'com.deepchat.plugins.fixture',
    serverName,
    runtimeId: 'fixture-runtime',
    startMode,
    surfaces: startMode === 'onDemand' ? ['tools'] : ['tools', 'prompts', 'resources'],
    toolCatalogPath: startMode === 'onDemand' ? '/fixture/tools.json' : undefined,
    toolCatalog:
      startMode === 'onDemand'
        ? {
            version: '1.0.0',
            tools: [
              {
                name: 'fixture_tool',
                description: 'Fixture tool',
                inputSchema: { type: 'object', properties: {} }
              }
            ]
          }
        : undefined,
    adapter,
    launchGuard
  })
}

describe('PluginRuntimeSupervisor', () => {
  it('quarantines a stale fingerprint and allows one explicit retry without changing intent', async () => {
    const { store, values } = createSafetyStore()
    const firstSupervisor = new PluginRuntimeSupervisor()
    const firstPort = createProcessPort()
    firstSupervisor.attachSafetyStore(store)
    firstSupervisor.attachProcessPort(firstPort.port)
    register(firstSupervisor, 'fixture', 'onDemand', undefined, {
      verify: vi.fn().mockResolvedValue(runtimeFingerprint('a'))
    })
    await firstSupervisor.ensureRunning('fixture', 'tool')
    expect(values.size).toBe(1)

    const restartedSupervisor = new PluginRuntimeSupervisor()
    const restartedPort = createProcessPort()
    restartedSupervisor.attachSafetyStore(store)
    restartedSupervisor.attachProcessPort(restartedPort.port)
    register(restartedSupervisor, 'fixture', 'onDemand', undefined, {
      verify: vi.fn().mockResolvedValue(runtimeFingerprint('a'))
    })

    expect(restartedSupervisor.getState('fixture')).toMatchObject({ state: 'quarantined' })
    await expect(restartedSupervisor.ensureRunning('fixture', 'tool')).rejects.toThrow(
      'quarantined after an unclean exit'
    )
    expect(restartedPort.port.start).not.toHaveBeenCalled()

    await restartedSupervisor.retryRuntime('com.deepchat.plugins.fixture', 'fixture')
    expect(restartedPort.port.start).toHaveBeenCalledOnce()
    expect(restartedPort.port.stop).toHaveBeenCalledOnce()
    expect(restartedSupervisor.getState('fixture')).toMatchObject({ state: 'stopped' })
    expect(values.size).toBe(0)
  })

  it('recovers the exact stale adapter launch before an authorized retry', async () => {
    const { store } = createSafetyStore()
    const firstSupervisor = new PluginRuntimeSupervisor()
    const firstPort = createProcessPort()
    const firstAdapter = {
      start: vi.fn().mockImplementation(async (_reason, safetyHooks) => {
        safetyHooks?.updateLaunchContext({
          endpoint: '/tmp/deepchat-cua-123-aabbccddeeff.sock',
          endpointDevice: '10',
          endpointInode: '20'
        })
      }),
      stop: vi.fn().mockResolvedValue(undefined),
      recoverStaleLaunch: vi.fn().mockResolvedValue(undefined)
    }
    firstSupervisor.attachSafetyStore(store)
    firstSupervisor.attachProcessPort(firstPort.port)
    register(firstSupervisor, 'fixture', 'onDemand', firstAdapter, {
      verify: vi.fn().mockResolvedValue(runtimeFingerprint('a'))
    })
    await firstSupervisor.ensureRunning('fixture', 'tool')

    const restartedSupervisor = new PluginRuntimeSupervisor()
    const restartedPort = createProcessPort()
    const restartedAdapter = {
      start: vi.fn().mockImplementation(async (_reason, safetyHooks) => {
        safetyHooks?.updateLaunchContext({
          endpoint: '/tmp/deepchat-cua-456-001122334455.sock'
        })
      }),
      stop: vi.fn().mockResolvedValue(undefined),
      recoverStaleLaunch: vi.fn().mockResolvedValue(undefined)
    }
    restartedSupervisor.attachSafetyStore(store)
    restartedSupervisor.attachProcessPort(restartedPort.port)
    register(restartedSupervisor, 'fixture', 'onDemand', restartedAdapter, {
      verify: vi.fn().mockResolvedValue(runtimeFingerprint('a'))
    })

    await restartedSupervisor.retryRuntime('com.deepchat.plugins.fixture', 'fixture')

    expect(restartedAdapter.recoverStaleLaunch).toHaveBeenCalledWith({
      endpoint: '/tmp/deepchat-cua-123-aabbccddeeff.sock',
      endpointDevice: '10',
      endpointInode: '20'
    })
    expect(restartedAdapter.recoverStaleLaunch.mock.invocationCallOrder[0]).toBeLessThan(
      restartedAdapter.start.mock.invocationCallOrder[0]
    )
  })

  it('stops a locally owned daemon before retrying after its proxy exits', async () => {
    const supervisor = new PluginRuntimeSupervisor()
    const { port, running, active } = createProcessPort()
    const { store } = createSafetyStore()
    const adapter = {
      start: vi.fn().mockResolvedValue(undefined),
      stop: vi.fn().mockResolvedValue(undefined),
      recoverStaleLaunch: vi.fn().mockResolvedValue(undefined)
    }
    supervisor.attachSafetyStore(store)
    supervisor.attachProcessPort(port)
    register(supervisor, 'fixture', 'onDemand', adapter, {
      verify: vi.fn().mockResolvedValue(runtimeFingerprint('a'))
    })
    await supervisor.ensureRunning('fixture', 'tool')
    running.delete('fixture')
    active.delete('fixture')

    await expect(supervisor.ensureRunning('fixture', 'tool')).rejects.toThrow(
      'quarantined after an unclean exit'
    )
    await supervisor.retryRuntime('com.deepchat.plugins.fixture', 'fixture')

    expect(adapter.start).toHaveBeenCalledTimes(2)
    expect(adapter.stop).toHaveBeenCalledTimes(2)
    expect(adapter.recoverStaleLaunch).not.toHaveBeenCalled()
    expect(adapter.stop.mock.invocationCallOrder[0]).toBeLessThan(
      adapter.start.mock.invocationCallOrder[1]
    )
  })

  it('fails closed when persisted runtime safety evidence is malformed', () => {
    const supervisor = new PluginRuntimeSupervisor()
    const { store, values } = createSafetyStore()
    values.set(JSON.stringify(['com.deepchat.plugins.fixture', 'fixture-runtime', 'fixture']), {
      schemaVersion: 1
    })
    supervisor.attachSafetyStore(store)

    expect(() =>
      register(supervisor, 'fixture', 'onDemand', undefined, {
        verify: vi.fn().mockResolvedValue(runtimeFingerprint('a'))
      })
    ).toThrow('safety evidence is corrupt')
    expect(supervisor.ownsServer('fixture')).toBe(false)
  })

  it('fails closed when persisted launch context is malformed', async () => {
    const { store, values } = createSafetyStore()
    const firstSupervisor = new PluginRuntimeSupervisor()
    firstSupervisor.attachSafetyStore(store)
    firstSupervisor.attachProcessPort(createProcessPort().port)
    register(firstSupervisor, 'fixture', 'onDemand', undefined, {
      verify: vi.fn().mockResolvedValue(runtimeFingerprint('a'))
    })
    await firstSupervisor.ensureRunning('fixture', 'tool')
    const [key, sentinel] = [...values.entries()][0]
    values.set(key, {
      ...(sentinel as object),
      launchContext: { endpoint: 42 }
    })

    const restartedSupervisor = new PluginRuntimeSupervisor()
    restartedSupervisor.attachSafetyStore(store)

    expect(() =>
      register(restartedSupervisor, 'fixture', 'onDemand', undefined, {
        verify: vi.fn().mockResolvedValue(runtimeFingerprint('a'))
      })
    ).toThrow('invalid launch context')
    expect(restartedSupervisor.ownsServer('fixture')).toBe(false)
  })

  it('does not grant retry authorization to a runtime that is not quarantined', async () => {
    const supervisor = new PluginRuntimeSupervisor()
    const { port } = createProcessPort()
    const { store } = createSafetyStore()
    supervisor.attachSafetyStore(store)
    supervisor.attachProcessPort(port)
    register(supervisor, 'fixture', 'onDemand', undefined, {
      verify: vi.fn().mockResolvedValue(runtimeFingerprint('a'))
    })

    await expect(
      supervisor.retryRuntime('com.deepchat.plugins.fixture', 'fixture')
    ).rejects.toThrow('is not quarantined')
    expect(port.start).not.toHaveBeenCalled()
  })

  it('keeps integrity failure distinct from quarantine until artifacts are repaired', async () => {
    const { store } = createSafetyStore()
    const firstSupervisor = new PluginRuntimeSupervisor()
    firstSupervisor.attachSafetyStore(store)
    firstSupervisor.attachProcessPort(createProcessPort().port)
    register(firstSupervisor, 'fixture', 'onDemand', undefined, {
      verify: vi.fn().mockResolvedValue(runtimeFingerprint('a'))
    })
    await firstSupervisor.ensureRunning('fixture', 'tool')

    const restartedSupervisor = new PluginRuntimeSupervisor()
    const restartedPort = createProcessPort()
    const verify = vi.fn().mockRejectedValue(new Error('runtime integrity mismatch'))
    restartedSupervisor.attachSafetyStore(store)
    restartedSupervisor.attachProcessPort(restartedPort.port)
    register(restartedSupervisor, 'fixture', 'onDemand', undefined, { verify })

    await expect(restartedSupervisor.ensureRunning('fixture', 'tool')).rejects.toThrow(
      'runtime integrity mismatch'
    )
    expect(restartedSupervisor.getState('fixture')).toMatchObject({
      state: 'quarantined',
      integrityError: expect.stringContaining('runtime integrity mismatch')
    })
    await expect(
      restartedSupervisor.retryRuntime('com.deepchat.plugins.fixture', 'fixture')
    ).rejects.toThrow('cannot be retried')
    expect(restartedPort.port.start).not.toHaveBeenCalled()

    verify.mockResolvedValue(runtimeFingerprint('a'))
    await expect(
      restartedSupervisor.testRuntime('com.deepchat.plugins.fixture', 'fixture')
    ).rejects.toThrow('quarantined after an unclean exit')
    const repairedState = restartedSupervisor.getState('fixture')
    expect(repairedState).toMatchObject({ state: 'quarantined' })
    expect(repairedState).not.toHaveProperty('integrityError')

    await restartedSupervisor.retryRuntime('com.deepchat.plugins.fixture', 'fixture')
    expect(restartedPort.port.start).toHaveBeenCalledOnce()
    expect(restartedPort.port.stop).toHaveBeenCalledOnce()
  })

  it('exposes only committed on-demand catalogs and rejects missing discovery contracts', () => {
    const supervisor = new PluginRuntimeSupervisor()

    expect(() =>
      supervisor.registerServer({
        pluginId: 'com.deepchat.plugins.fixture',
        serverName: 'missing-catalog',
        startMode: 'onDemand',
        surfaces: ['tools']
      })
    ).toThrow('requires a tools-only static catalog')

    supervisor.registerServer(
      {
        pluginId: 'com.deepchat.plugins.fixture',
        serverName: 'catalog-server',
        displayName: 'Catalog Server',
        startMode: 'onDemand',
        surfaces: ['tools'],
        toolCatalogPath: '/fixture/tools.json',
        toolCatalog: {
          version: '1.0.0',
          tools: [
            {
              name: 'fixture_tool',
              description: 'Fixture tool',
              inputSchema: { type: 'object', properties: {} }
            }
          ]
        }
      },
      { ready: false }
    )

    expect(supervisor.getAvailableToolCatalogs()).toEqual([])
    expect(supervisor.getAvailableToolServerNames()).toEqual([])
    supervisor.commitPluginRegistration('com.deepchat.plugins.fixture')
    expect(supervisor.getAvailableToolCatalogs()).toEqual([
      expect.objectContaining({
        serverName: 'catalog-server',
        displayName: 'Catalog Server'
      })
    ])
    expect(supervisor.getAvailableToolServerNames()).toEqual(['catalog-server'])
  })

  it('gates staged registrations without exposing them before commit', async () => {
    const supervisor = new PluginRuntimeSupervisor()
    const { port } = createProcessPort()
    supervisor.attachProcessPort(port)
    supervisor.registerServer(
      {
        pluginId: 'com.deepchat.plugins.fixture',
        serverName: 'fixture',
        startMode: 'eager',
        surfaces: ['tools']
      },
      { ready: false }
    )

    expect(supervisor.ownsServer('fixture')).toBe(true)
    expect(supervisor.isServerAvailable('fixture')).toBe(false)
    expect(supervisor.getRegistration('fixture')).toBeUndefined()
    await expect(supervisor.ensureRunning('fixture', 'reconcile')).rejects.toThrow(
      'registration is not ready'
    )

    supervisor.commitPluginRegistration('com.deepchat.plugins.fixture')
    expect(supervisor.isServerAvailable('fixture')).toBe(true)
    expect(supervisor.getRegistration('fixture')).toMatchObject({ serverName: 'fixture' })
    await expect(supervisor.ensureRunning('fixture', 'reconcile')).resolves.toBeUndefined()
  })

  it('reconciles independent eager servers concurrently', async () => {
    const supervisor = new PluginRuntimeSupervisor()
    const { port, running, active } = createProcessPort()
    const firstStart = deferred<void>()
    vi.mocked(port.start).mockImplementation(async (serverName) => {
      active.add(serverName)
      if (serverName === 'first') {
        await firstStart.promise
      }
      running.add(serverName)
    })
    supervisor.attachProcessPort(port)
    register(supervisor, 'first')
    register(supervisor, 'second')

    const reconcile = supervisor.reconcileAll()
    await vi.waitFor(() => expect(port.start).toHaveBeenCalledTimes(2))
    firstStart.resolve()
    await reconcile

    expect(running).toEqual(new Set(['first', 'second']))
  })

  it('keeps a retired ownership gate when disable cleanup fails', async () => {
    const supervisor = new PluginRuntimeSupervisor()
    const { port, running, active } = createProcessPort()
    supervisor.attachProcessPort(port)
    register(supervisor, 'fixture')
    await supervisor.ensureRunning('fixture', 'reconcile')
    vi.mocked(port.stop).mockRejectedValueOnce(new Error('stop failed'))

    await expect(supervisor.unregisterPlugin('com.deepchat.plugins.fixture')).rejects.toThrow(
      'Failed to stop plugin runtime servers'
    )

    expect(supervisor.ownsServer('fixture')).toBe(true)
    expect(supervisor.isServerAvailable('fixture')).toBe(false)
    expect(supervisor.getRegistration('fixture')).toBeUndefined()
    await expect(supervisor.ensureRunning('fixture', 'tool')).rejects.toThrow('is being disabled')
    expect(running.has('fixture')).toBe(true)
    expect(active.has('fixture')).toBe(true)

    await supervisor.unregisterPlugin('com.deepchat.plugins.fixture')
    expect(supervisor.ownsServer('fixture')).toBe(false)
  })

  it('fails closed when the process port returns without a running client', async () => {
    const supervisor = new PluginRuntimeSupervisor()
    const { port } = createProcessPort()
    vi.mocked(port.start).mockResolvedValue(undefined)
    supervisor.attachProcessPort(port)
    register(supervisor, 'fixture')

    await expect(supervisor.ensureRunning('fixture', 'reconcile')).rejects.toThrow(
      'did not reach running state'
    )
    expect(supervisor.getState('fixture')).toEqual({
      state: 'error',
      lastError: 'Plugin runtime server "fixture" did not reach running state'
    })
  })

  it('blocks new starts and escalates a hanging normal stop during shutdown', async () => {
    const supervisor = new PluginRuntimeSupervisor()
    const { port, running, active } = createProcessPort()
    const normalStop = deferred<void>()
    const adapter = {
      start: vi.fn().mockResolvedValue(undefined),
      stop: vi.fn().mockResolvedValue(undefined)
    }
    supervisor.attachProcessPort(port)
    register(supervisor, 'fixture', 'eager', adapter)
    await supervisor.ensureRunning('fixture', 'reconcile')
    vi.mocked(port.stop).mockImplementation(async (serverName, mode) => {
      if (mode === 'normal') {
        await normalStop.promise
      }
      running.delete(serverName)
      active.delete(serverName)
    })

    const disable = supervisor.requestExternalStop('fixture')
    await vi.waitFor(() => expect(port.stop).toHaveBeenCalledWith('fixture', 'normal'))
    await supervisor.shutdown()

    expect(port.stop).toHaveBeenCalledWith('fixture', 'shutdown')
    expect(adapter.stop).toHaveBeenCalledTimes(1)
    expect(supervisor.isServerAvailable('fixture')).toBe(false)
    await expect(supervisor.ensureRunning('fixture', 'tool')).rejects.toThrow('shutting down')

    normalStop.resolve()
    await disable
  })
})
